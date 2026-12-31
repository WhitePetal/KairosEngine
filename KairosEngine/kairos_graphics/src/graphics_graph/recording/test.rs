use super::{TextureDesc, TextureUsages};
use crate::graphics_graph::recording::{
    ColorLoad::{Clear, Load},
    Draw, GraphicsGraph, Operation, RecordingError, TextureSource, TextureUse,
};
use kairos_color::Color;

pub(super) fn color_desc() -> TextureDesc {
    TextureDesc::d2([64, 64], crate::texture::TextureFormat::Rgba8Unorm).unwrap()
}

#[test]
fn reverse_submission_preserves_shadow_main_and_ui_versions() {
    let recorded = GraphicsGraph::scope(|mut graph| {
        let mut shadow = graph.create_command("Shadow");
        let mut main = graph.create_command("Main");
        let mut ui = graph.create_command("UI");
        let map = graph.create_texture("shadow map", color_desc());
        let color = graph.create_texture("color", color_desc());

        let map = shadow.render_pass("Shadow", |pass| {
            pass.color_attachment(map, Clear(Color::WHITE))
        });
        let color = main.render_pass("Main", |mut pass| {
            let input = pass.sample(&map);
            pass.color_attachment(color, Clear(Color::BLACK))
                .draw_sampled(input)
        });
        let color = ui.render_pass("UI", |pass| pass.color_attachment(color, Load));

        graph.export(color);
        graph.submit(ui);
        graph.submit(main);
        graph.submit(shadow);
        graph.compile()
    })
    .unwrap();

    let [output] = recorded.exports() else {
        panic!("expected one export")
    };
    let ui = recorded.producer(*output).unwrap();
    assert_eq!(ui.label, "UI");
    assert!(matches!(ui.operation, Operation::Render { load: Load, .. }));
    assert_eq!(ui.previous.texture, output.texture);
    assert_ne!(ui.previous, *output);

    let main = recorded.producer(ui.previous).unwrap();
    assert_eq!(main.label, "Main");
    assert_eq!(main.output, ui.previous);
    assert_eq!(main.previous.source, TextureSource::Uninitialized);
    let Operation::Render {
        load,
        samples,
        draws,
    } = &main.operation
    else {
        panic!("Main must sample the shadow map in a render pass")
    };
    assert_eq!(*load, Clear(Color::BLACK));
    let [map] = samples.as_slice() else {
        panic!("expected one sample")
    };
    assert_eq!(draws, &[Draw::Sampled(*map)]);
    let shadow = recorded.producer(*map).unwrap();
    assert_eq!(shadow.label, "Shadow");
    assert_eq!(shadow.output, *map);
    assert_ne!(map.texture, output.texture);
}

#[test]
fn explicit_copy_preserves_imported_color_for_sampling_during_load() {
    let recorded = GraphicsGraph::scope(|mut graph| {
        let color = graph.import_texture("scene", color_desc(), TextureUsages::all());
        let snapshot = graph.create_texture("snapshot", color_desc());
        let mut command = graph.create_command("Water");
        let snapshot = command.copy_texture("Save scene", &color, snapshot);
        let color = command.render_pass("Water", |mut pass| {
            let scene = pass.sample(&snapshot);
            pass.color_attachment(color, Load).draw_sampled(scene)
        });
        graph.submit(command);
        graph.export(color);
        graph.compile()
    })
    .unwrap();

    let [copy, water] = recorded.tasks() else {
        panic!("only the requested copy and draw")
    };
    let Operation::Copy { source } = copy.operation else {
        panic!("expected explicit copy")
    };
    assert_eq!(source.source, TextureSource::Imported);
    assert_eq!(source, water.previous);
    assert_eq!(copy.previous.source, TextureSource::Uninitialized);
    assert_eq!(copy.previous.texture, copy.output.texture);
    assert_ne!(copy.output.texture, water.output.texture);
    let Operation::Render {
        load,
        samples,
        draws,
    } = &water.operation
    else {
        panic!("Water must draw from the explicit snapshot")
    };
    assert_eq!(*load, Load);
    assert_eq!(samples, &[copy.output]);
    assert_eq!(draws, &[Draw::Sampled(copy.output)]);
    assert_eq!(recorded.exports(), &[water.output]);
}

#[test]
fn unsubmitted_writes_cannot_feed_declared_samples() {
    let result = GraphicsGraph::scope(|mut graph| {
        let mut producer = graph.create_command("shadow");
        let mut consumer = graph.create_command("main");
        let map = graph.create_texture("shadow map", color_desc());
        let color = graph.create_texture("color", color_desc());
        let map = producer.render_pass("Shadow", |pass| {
            pass.color_attachment(map, Clear(Color::WHITE))
        });
        let color = consumer.render_pass("Main", |mut pass| {
            // Even a declaration with no draw is part of the recorded access list.
            let _ = pass.sample(&map);
            pass.color_attachment(color, Clear(Color::BLACK))
        });
        graph.submit(consumer);
        graph.export(color);
        graph.compile()
    });
    assert!(matches!(result, Err(RecordingError::MissingProducer {
        texture, usage: TextureUse::Sample(pass), ..
    }) if texture == "shadow map" && pass == "Main"));
}

#[test]
fn matching_local_slots_do_not_resolve_foreign_exports() {
    let record = || {
        GraphicsGraph::scope(|mut graph| {
            let mut cmd = graph.create_command("Main");
            let color = graph.create_texture("color", color_desc());
            let color = cmd.render_pass("Main", |p| p.color_attachment(color, Clear(Color::BLACK)));
            graph.submit(cmd);
            graph.export(color);
            graph.compile().unwrap()
        })
    };
    let first = record();
    let second = record();
    let foreign = first.exports()[0];
    assert_eq!(first.texture_label(foreign.texture), Some("color"));
    assert!(second.producer(foreign).is_none());
    assert!(second.binding(foreign).is_none());
    assert!(
        second
            .physical_texture(first.physical_textures()[0].id)
            .is_none()
    );
    assert!(second.texture_label(foreign.texture).is_none());
}

#[test]
fn export_requires_its_producer_even_without_a_consuming_pass() {
    let result = GraphicsGraph::scope(|mut graph| {
        let mut cmd = graph.create_command("Copy");
        let source = graph.import_texture("scene", color_desc(), TextureUsages::all());
        let target = graph.create_texture("snapshot", color_desc());
        graph.export(cmd.copy_texture("Save", &source, target));
        graph.compile()
    });
    assert!(matches!(
        result,
        Err(RecordingError::MissingProducer {
            usage: TextureUse::Export,
            ..
        })
    ));
}

#[test]
fn diamond_keeps_both_readers_of_the_same_version_before_overwrite() {
    let graph = GraphicsGraph::scope(|mut graph| {
        let mut cmd = graph.create_command("diamond");
        let color = graph.create_texture("color", color_desc());
        let a = cmd.render_pass("A", |p| p.color_attachment(color, Clear(Color::BLACK)));
        let b = cmd.copy_texture("B", &a, graph.create_texture("left", color_desc()));
        let c = cmd.copy_texture("C", &a, graph.create_texture("right", color_desc()));
        let d = cmd.render_pass("D", |mut pass| {
            let left = pass.sample(&b);
            let right = pass.sample(&c);
            pass.color_attachment(a, Clear(Color::WHITE))
                .draw_sampled(right)
                .draw_sampled(left)
        });
        graph.export(d);
        graph.submit(cmd);
        graph.compile().unwrap()
    });

    let [a, first, second, d] = graph.tasks() else {
        panic!("each node of the diamond must run once")
    };
    assert_eq!(a.label, "A");
    let mut branches = [first.label.as_str(), second.label.as_str()];
    branches.sort();
    assert_eq!(branches, ["B", "C"]);
    assert_eq!(d.label, "D");
    assert_eq!(graph.exports(), &[d.output]);
    let Operation::Render { samples, draws, .. } = &d.operation else {
        panic!("expected the two branches to join at D")
    };
    let [left, right] = samples.as_slice() else {
        panic!("D must declare both branches")
    };
    assert_ne!(left.texture, right.texture);
    assert_eq!(draws, &[Draw::Sampled(*right), Draw::Sampled(*left)]);
    assert_eq!(d.previous, a.output);
    for branch in samples {
        let copy = graph.producer(*branch).unwrap();
        assert!(matches!(copy.operation, Operation::Copy { source } if source == d.previous));
    }
}
