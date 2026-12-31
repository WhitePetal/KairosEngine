use super::{TextureUsages, test::color_desc};
use crate::graphics_graph::recording::{
    ColorLoad::{Clear, Load},
    CycleConstraint, GraphicsGraph, RecordingError, TextureSource, TextureUse, UseInterval,
};
use kairos_color::Color;

#[test]
fn present_follows_both_inputs_and_load_regardless_of_command_order() {
    let graph = GraphicsGraph::scope(|mut graph| {
        let mut ui = graph.create_command("UI");
        let _unused = graph.create_command("unsubmitted");
        let mut main = graph.create_command("Main");
        let mut reflection = graph.create_command("Reflection");
        let mut shadow = graph.create_command("Shadow");
        let map = graph.create_texture("shadow", color_desc());
        let mirror = graph.create_texture("reflection", color_desc());
        let color = graph.create_texture("color", color_desc());
        let map = shadow.render_pass("Shadow", |p| p.color_attachment(map, Clear(Color::WHITE)));
        let mirror = reflection.render_pass("Reflection", |p| {
            p.color_attachment(mirror, Clear(Color::BLACK))
        });
        let color = main.render_pass("Main", |mut p| {
            let shadow = p.sample(&map);
            let reflection = p.sample(&mirror);
            p.color_attachment(color, Clear(Color::BLACK))
                .draw_sampled(shadow)
                .draw_sampled(reflection)
        });
        let color = ui.render_pass("UI", |p| p.color_attachment(color, Load));
        graph.present(color);
        graph.submit(ui);
        graph.submit(shadow);
        graph.submit(main);
        graph.submit(reflection);
        graph.compile().unwrap()
    });

    let [a, b, main, ui] = graph.tasks() else {
        panic!("expected four tasks")
    };
    let mut inputs = [a.label.as_str(), b.label.as_str()];
    inputs.sort();
    assert_eq!(inputs, ["Reflection", "Shadow"]);
    assert_eq!(main.label, "Main");
    assert_eq!(ui.label, "UI");
    assert_eq!(graph.presents(), &[ui.output]);
    assert_eq!(
        graph.interval(a.output),
        Some(UseInterval { first: 0, last: 2 })
    );
    assert_eq!(
        graph.interval(b.output),
        Some(UseInterval { first: 1, last: 2 })
    );
    assert_eq!(
        graph.interval(main.output),
        Some(UseInterval { first: 2, last: 3 })
    );
    assert_eq!(
        graph.interval(ui.output),
        Some(UseInterval { first: 3, last: 4 })
    );
}

#[test]
fn only_load_keeps_the_previous_write_alive() {
    for load in [Clear(Color::RED), Load] {
        let graph = GraphicsGraph::scope(|mut graph| {
            let mut cmd = graph.create_command("layers");
            let color = graph.create_texture("color", color_desc());
            let color = cmd.render_pass("A", |p| p.color_attachment(color, Clear(Color::BLACK)));
            let color = cmd.render_pass("B", |p| p.color_attachment(color, load));
            graph.export(color);
            graph.submit(cmd);
            graph.compile().unwrap()
        });
        let b = graph.producer(graph.exports()[0]).unwrap();
        assert_eq!(b.label, "B");
        match load {
            Clear(_) => {
                assert_eq!(graph.tasks().len(), 1);
                assert_eq!(graph.interval(b.previous), None);
                assert!(graph.producer(b.previous).is_none());
            }
            Load => {
                assert_eq!(graph.tasks().len(), 2);
                assert_eq!(graph.tasks()[0].label, "A");
                assert_eq!(
                    graph.interval(b.previous),
                    Some(UseInterval { first: 0, last: 1 })
                );
            }
        }
    }
}

#[test]
fn external_effects_keep_their_inputs_but_ordering_alone_does_not_keep_work() {
    let plan = GraphicsGraph::scope(|mut graph| {
        let mut cmd = graph.create_command("offscreen");
        let input = graph.create_texture("input", color_desc());
        let input = cmd.render_pass("input", |p| p.color_attachment(input, Clear(Color::WHITE)));
        let unused = cmd.copy_texture("unused", &input, graph.create_texture("dead", color_desc()));
        let capture = cmd.copy_texture(
            "capture",
            &input,
            graph.import_texture("external", color_desc(), TextureUsages::all()),
        );
        let other = graph.create_texture("aux", color_desc());
        let other = cmd.render_pass("other", |p| p.color_attachment(other, Clear(Color::BLACK)));
        let capture = capture.producer().unwrap();
        let other = other.producer().unwrap();
        graph.mark_side_effect(capture);
        graph.mark_side_effect(other);
        graph.order_before(unused.producer().unwrap(), other);
        graph.order_before(capture, other);
        graph.submit(cmd);
        graph.compile().unwrap()
    });

    let names: Vec<_> = plan
        .tasks()
        .iter()
        .map(|task| task.label.as_str())
        .collect();
    assert_eq!(names, ["input", "capture", "other"]);
    assert_eq!(
        plan.interval(plan.tasks()[1].output),
        Some(UseInterval { first: 1, last: 1 })
    );
}

#[test]
fn overwrite_waits_for_all_live_readers_even_across_a_culled_write() {
    let plan = GraphicsGraph::scope(|mut graph| {
        let mut cmd = graph.create_command("layers");
        let color = graph.create_texture("color", color_desc());
        let color = cmd.render_pass("opaque", |p| p.color_attachment(color, Clear(Color::BLACK)));
        let copy = cmd.copy_texture("copy", &color, graph.create_texture("copy", color_desc()));
        let sampled = graph.create_texture("sampled", color_desc());
        let sampled = cmd.render_pass("sample", |mut p| {
            let input = p.sample(&color);
            p.color_attachment(sampled, Clear(Color::WHITE))
                .draw_sampled(input)
        });
        let color = cmd.render_pass("dead", |p| p.color_attachment(color, Clear(Color::WHITE)));
        let color = cmd.render_pass("overwrite", |p| {
            p.color_attachment(color, Clear(Color::RED))
        });
        graph.export(copy);
        graph.export(sampled);
        graph.present(color);
        graph.submit(cmd);
        graph.compile().unwrap()
    });
    let [opaque, a, b, overwrite] = plan.tasks() else {
        panic!("expected four live tasks")
    };
    assert_eq!(opaque.label, "opaque");
    let mut readers = [a.label.as_str(), b.label.as_str()];
    readers.sort();
    assert_eq!(readers, ["copy", "sample"]);
    assert_eq!(overwrite.label, "overwrite");
    assert_eq!(
        plan.interval(opaque.output),
        Some(UseInterval { first: 0, last: 2 })
    );
}

#[test]
fn forced_overwrite_before_an_old_reader_reports_the_conflicting_edges() {
    let result = GraphicsGraph::scope(|mut graph| {
        let mut cmd = graph.create_command("layers");
        let color = graph.import_texture("scene", color_desc(), TextureUsages::all());
        let target = graph.create_texture("snapshot", color_desc());
        let copy = cmd.copy_texture("save", &color, target);
        let color = cmd.render_pass("overwrite", |p| {
            p.color_attachment(color, Clear(Color::WHITE))
        });
        graph.order_before(color.producer().unwrap(), copy.producer().unwrap());
        graph.export(copy);
        graph.present(color);
        graph.submit(cmd);
        graph.compile()
    });
    let Err(RecordingError::Cycle { constraints }) = result else {
        panic!("expected a cycle")
    };
    assert!(constraints.iter().any(|edge| matches!(edge,
        CycleConstraint::Explicit { before, after } if before == "overwrite" && after == "save"
    )));
    assert!(constraints.iter().any(|edge| matches!(edge,
        CycleConstraint::Texture {
            texture, version,
            before: TextureUse::CopySource(reader),
            after: TextureUse::ColorAttachment { pass: writer, .. },
        } if texture == "scene" && version.source == TextureSource::Imported && reader == "save" && writer == "overwrite"
    )));
}

#[test]
fn sampling_the_color_target_requires_an_explicit_snapshot() {
    let result = GraphicsGraph::scope(|mut graph| {
        let mut cmd = graph.create_command("water");
        let color = graph.import_texture("scene", color_desc(), TextureUsages::all());
        let color = cmd.render_pass("Water", |mut pass| {
            let scene = pass.sample(&color);
            pass.color_attachment(color, Load).draw_sampled(scene)
        });
        graph.export(color);
        graph.submit(cmd);
        graph.compile()
    });
    assert!(matches!(result, Err(RecordingError::AccessConflict {
        pass, texture, version, load: Load
    }) if pass == "Water" && texture == "scene" && version.source == TextureSource::Imported));
}

#[test]
fn uninitialized_contents_cannot_be_loaded_or_handed_to_the_host() {
    let result = GraphicsGraph::scope(|mut graph| {
        let mut cmd = graph.create_command("layers");
        let color = graph.create_texture("color", color_desc());
        let color = cmd.render_pass("UI", |p| p.color_attachment(color, Load));
        graph.submit(cmd);
        graph.present(color);
        graph.compile()
    });
    assert!(matches!(result, Err(RecordingError::UninitializedRead {
        texture, version, usage: TextureUse::ColorAttachment { pass, load: Load }
    }) if texture == "color" && version.source == TextureSource::Uninitialized && pass == "UI"));

    let result = GraphicsGraph::scope(|mut graph| {
        let target = graph.create_texture("empty", color_desc());
        graph.export(target);
        graph.compile()
    });
    assert!(matches!(
        result,
        Err(RecordingError::UninitializedRead {
            usage: TextureUse::Export,
            ..
        })
    ));
}

#[test]
fn two_live_writes_keep_storage_order_without_a_content_dependency() {
    let plan = GraphicsGraph::scope(|mut graph| {
        let mut cmd = graph.create_command("capture");
        let color = graph.import_texture("external", color_desc(), TextureUsages::all());
        let first = cmd.render_pass("first", |p| p.color_attachment(color, Clear(Color::WHITE)));
        graph.mark_side_effect(first.producer().unwrap());
        let source = graph.import_texture("source", color_desc(), TextureUsages::all());
        let last = cmd.copy_texture("last", &source, first);
        graph.export(last);
        graph.submit(cmd);
        graph.compile().unwrap()
    });
    let [first, last] = plan.tasks() else {
        panic!("both writes are observable")
    };
    assert_eq!(first.label, "first");
    assert_eq!(last.label, "last");
    assert_eq!(
        plan.interval(first.output),
        Some(UseInterval { first: 0, last: 0 })
    );
}

#[test]
fn direct_import_handoff_needs_no_task_even_with_an_unused_branch() {
    let recording = GraphicsGraph::scope(|mut graph| {
        let mut cmd = graph.create_command("unused");
        let target = graph.create_texture("scratch", color_desc());
        let _ = cmd.render_pass("dead", |p| p.color_attachment(target, Clear(Color::BLACK)));
        let color = graph.import_texture("ready", color_desc(), TextureUsages::all());
        graph.present(color);
        graph.submit(cmd);
        graph.finish().unwrap()
    });
    let unused = recording.commands().next().unwrap().passes[0].output;
    let plan = recording.compile().unwrap();
    let ready = plan.presents()[0];
    assert!(plan.tasks().is_empty());
    assert!(plan.producer(ready).is_none());
    assert_eq!(
        plan.interval(ready),
        Some(UseInterval { first: 0, last: 0 })
    );
    assert_eq!(plan.interval(unused), None);
    assert_eq!(plan.binding(unused), None);
    assert_eq!(
        plan.binding(ready),
        Some(super::TextureBinding::Imported(ready.texture))
    );
    assert!(plan.physical_textures().is_empty());
}
