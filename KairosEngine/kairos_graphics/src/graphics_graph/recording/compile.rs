//! Compile only declared work. A version's producer is fixed at record time,
//! independent of the order in which commands reach the graph.

use std::collections::{HashMap, HashSet};

use petgraph::{
    algo::{kosaraju_scc, toposort},
    graphmap::DiGraphMap,
};

use super::{
    CycleConstraint, PassId, PhysicalTexture, PhysicalTextureId, RecordedGraph, RecordedPass,
    RecordingError, RecordingId, TextureBinding, TextureDesc, TextureId, TextureMemory,
    TextureSource, TextureVersion, allocation::AllocationPlan, validation::ReadAccess,
};

/// Inclusive positions in the final task sequence. Position `tasks().len()`
/// denotes the host handoff after the last task, including for an empty plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UseInterval {
    pub first: usize,
    pub last: usize,
}

/// An owned, single-queue execution plan. No device objects or implicit work.
#[derive(Debug)]
pub struct CompiledGraph {
    tasks: Vec<RecordedPass>,
    allocations: AllocationPlan,
    intervals: HashMap<TextureVersion, UseInterval>,
    exports: Vec<TextureVersion>,
    presents: Vec<TextureVersion>,
    id: RecordingId,
    textures: Vec<super::Declaration>,
}

impl CompiledGraph {
    /// Only scheduled versions and host handoffs have bindings.
    pub fn binding(&self, version: TextureVersion) -> Option<TextureBinding> {
        self.interval(version)?;
        Some(
            self.allocations
                .binding(version, &self.textures[version.texture.index]),
        )
    }

    pub fn physical_textures(&self) -> &[PhysicalTexture] {
        &self.allocations.physical
    }

    /// Resolve a transient binding in this plan only.
    pub fn physical_texture(&self, id: PhysicalTextureId) -> Option<&PhysicalTexture> {
        self.allocations
            .physical
            .get(id.index)
            .filter(|t| t.id == id)
    }

    pub fn memory(&self) -> TextureMemory {
        self.allocations.memory
    }

    pub fn texture_desc(&self, texture: TextureId) -> Option<TextureDesc> {
        if texture.recording != self.id {
            return None;
        }
        self.textures.get(texture.index).map(|t| t.desc)
    }

    pub fn tasks(&self) -> &[RecordedPass] {
        &self.tasks
    }

    pub fn exports(&self) -> &[TextureVersion] {
        &self.exports
    }

    pub fn presents(&self) -> &[TextureVersion] {
        &self.presents
    }

    /// Only retained versions have an interval. A clear or copy destination
    /// does not extend the lifetime of the contents it replaces.
    pub fn interval(&self, version: TextureVersion) -> Option<UseInterval> {
        self.intervals.get(&version).copied()
    }

    pub fn producer(&self, version: TextureVersion) -> Option<&RecordedPass> {
        self.tasks
            .get(self.interval(version)?.first)
            .filter(|task| task.output == version)
    }

    pub fn texture_label(&self, texture: TextureId) -> Option<&str> {
        if texture.recording != self.id {
            return None;
        }
        self.textures.get(texture.index).map(|t| t.label.as_str())
    }
}

#[derive(Clone, Copy, Debug)]
enum Dependency {
    Explicit,
    Content(ReadAccess),
    ReadBeforeWrite(TextureVersion, ReadAccess),
    WriteBeforeWrite,
}

type Dependencies = DiGraphMap<PassId, Dependency>;

impl RecordedPass {
    fn id(&self) -> PassId {
        let TextureSource::Pass(id) = self.output.source else {
            unreachable!("a recorded pass always produces its output")
        };
        id
    }
}

impl RecordedGraph {
    fn live_passes(&self) -> HashSet<PassId> {
        // Only content dependencies keep work alive. Storage and explicit
        // ordering constraints apply once we know which passes survived.
        let mut pending: Vec<_> = self
            .exports
            .iter()
            .chain(&self.presents)
            .chain(&self.side_effects)
            .copied()
            .collect();
        let mut live = HashSet::new();
        while let Some(version) = pending.pop() {
            if let TextureSource::Pass(id) = version.source
                && live.insert(id)
            {
                let pass = self.pass(id);
                pending.extend(pass.reads().map(|(version, _)| version));
            }
        }
        live
    }

    fn schedule(&self) -> Result<Vec<PassId>, RecordingError> {
        let live = self.live_passes();
        let passes = self
            .commands()
            .flat_map(|c| &c.passes)
            .filter(|p| live.contains(&p.id()));
        let mut dependencies = Dependencies::with_capacity(live.len(), live.len());
        let mut overwrites = HashMap::new();

        // Find the next surviving write to each version, including imported
        // contents. Every version can have only one successor, so skipped
        // spans are disjoint even when the graph has long chains of clears.
        for pass in passes.clone() {
            let id = pass.id();
            dependencies.add_node(id);
            let mut previous = pass.previous;
            while let TextureSource::Pass(writer) = previous.source {
                if live.contains(&writer) {
                    dependencies.add_edge(writer, id, Dependency::WriteBeforeWrite);
                    break;
                }
                previous = self.pass(writer).previous;
            }
            overwrites.insert(previous, id);
        }

        for pass in passes {
            let id = pass.id();
            for (input, access) in pass.reads() {
                if let TextureSource::Pass(producer) = input.source {
                    dependencies.add_edge(producer, id, Dependency::Content(access));
                }
                // A Load reads and writes its own attachment in one pass.
                if let Some(&next) = overwrites.get(&input)
                    && next != id
                {
                    dependencies.add_edge(id, next, Dependency::ReadBeforeWrite(input, access));
                }
            }
        }
        for &(before, after) in &self.orders {
            if let (TextureSource::Pass(a), TextureSource::Pass(b)) = (before.source, after.source)
                && live.contains(&a)
                && live.contains(&b)
                && !dependencies.contains_edge(a, b)
            {
                dependencies.add_edge(a, b, Dependency::Explicit);
            }
        }
        toposort(&dependencies, None)
            .map_err(|cycle| self.cycle_error(&dependencies, cycle.node_id()))
    }

    // Only on failure, recover the actual cyclic component. Downstream
    // tasks blocked on that component are not part of the diagnosis.
    fn cycle_error(&self, graph: &Dependencies, member: PassId) -> RecordingError {
        let component = kosaraju_scc(graph)
            .into_iter()
            .find(|group| group.contains(&member))
            .expect("cycle belongs to an SCC");
        let members: HashSet<_> = component.into_iter().collect();
        let constraints = graph
            .all_edges()
            .filter(|(a, b, _)| members.contains(a) && members.contains(b))
            .map(|(a, b, &edge)| {
                let from = self.pass(a);
                let to = self.pass(b);
                let (version, before, after) = match edge {
                    Dependency::Explicit => {
                        return CycleConstraint::Explicit {
                            before: from.label.clone(),
                            after: to.label.clone(),
                        };
                    }
                    Dependency::Content(read) => {
                        (from.output, from.write_site(), to.read_site(read))
                    }
                    Dependency::ReadBeforeWrite(input, read) => {
                        (input, from.read_site(read), to.write_site())
                    }
                    Dependency::WriteBeforeWrite => {
                        (from.output, from.write_site(), to.write_site())
                    }
                };
                CycleConstraint::Texture {
                    texture: self.textures[version.texture.index].label.clone(),
                    version,
                    before,
                    after,
                }
            })
            .collect();
        RecordingError::Cycle { constraints }
    }

    /// Schedule the retained passes, then measure uses in that final order.
    pub fn compile(self) -> Result<CompiledGraph, RecordingError> {
        let order = self.schedule()?;
        // Keep the original slots until all live instructions have moved out.
        // PassId already addresses them, including gaps in command submission.
        let mut commands: Vec<_> = self
            .commands
            .into_iter()
            .map(|command| match command {
                Some(cmd) => cmd.passes.into_iter().map(Some).collect::<Vec<_>>(),
                None => Vec::new(),
            })
            .collect();
        let mut tasks = Vec::with_capacity(order.len());
        let mut intervals = HashMap::new();
        let mut touch = |version, index| {
            intervals
                .entry(version)
                .and_modify(|range: &mut UseInterval| range.last = index)
                .or_insert(UseInterval {
                    first: index,
                    last: index,
                });
        };
        for (position, id) in order.into_iter().enumerate() {
            let task = commands[id.command.0][id.index]
                .take()
                .expect("each scheduled pass was submitted once");
            for (input, _) in task.reads() {
                touch(input, position);
            }
            touch(task.output, position);
            tasks.push(task);
        }
        for &output in self.exports.iter().chain(&self.presents) {
            touch(output, tasks.len());
        }
        let allocations = AllocationPlan::build(&tasks, &intervals, &self.textures, &self.exports)?;
        Ok(CompiledGraph {
            allocations,
            tasks,
            intervals,
            exports: self.exports,
            presents: self.presents,
            id: self.id,
            textures: self.textures,
        })
    }
}
