use crate::graphics_graph::recording::*;
use crate::texture::TextureFormat;
use kairos_color::Color;

#[test]
fn derived_texture_keeps_edges_and_cannot_receive_a_mismatched_whole_copy() {
    let source_desc = TextureDesc::d2([1919, 1], TextureFormat::Rgba16Float).unwrap();
    let result = GraphicsGraph::scope(|mut graph| {
        let source = graph.import_texture("scene", source_desc, TextureUsages::COPY_SRC);
        let reduced = graph
            .texture_desc(&source)
            .half_resolution()
            .with_format(TextureFormat::R8Unorm)
            .unwrap();
        assert_eq!(reduced.size(), [960, 1]);
        let target = graph.create_texture("ao", reduced);
        let mut cmd = graph.create_command("copy");
        let output = cmd.copy_texture("reduce", &source, target);
        graph.submit(cmd);
        graph.export(output);
        graph.compile()
    });
    assert!(
        matches!(result, Err(RecordingError::IncompatibleCopy { pass, .. }) if pass == "reduce")
    );
}

#[test]
fn consecutive_loads_share_one_allocation_until_export() {
    let desc = TextureDesc::d2([64, 32], TextureFormat::Rgba16Float).unwrap();
    let plan = GraphicsGraph::scope(|mut graph| {
        let mut cmd = graph.create_command("scene");
        let color = graph.create_texture("color", desc);
        let color = cmd.render_pass("Opaque", |p| {
            p.color_attachment(color, ColorLoad::Clear(Color::BLACK))
        });
        let color = cmd.render_pass("Skybox", |p| p.color_attachment(color, ColorLoad::Load));
        let color = cmd.render_pass("Transparent", |p| {
            p.color_attachment(color, ColorLoad::Load)
        });
        graph.submit(cmd);
        graph.export_for(color, TextureUsages::SAMPLE);
        graph.compile().unwrap()
    });
    let [physical] = plan.physical_textures() else {
        panic!("expected one attachment")
    };
    assert_eq!(
        physical.usages,
        TextureUsages::COLOR_ATTACHMENT | TextureUsages::SAMPLE
    );
    assert_eq!(plan.tasks().len(), 3);
    for pass in plan.tasks() {
        assert_eq!(
            plan.binding(pass.output),
            Some(TextureBinding::Transient(physical.id))
        );
    }
    assert_eq!(plan.memory().peak_textures, 1);
    assert_eq!(plan.memory().peak_bytes, 16384);
}

#[test]
fn five_fullscreen_results_reuse_two_textures_including_the_export() {
    let desc = TextureDesc::d2([1920, 1080], TextureFormat::Rgba16Float).unwrap();
    let plan = GraphicsGraph::scope(|mut graph| {
        let mut cmd = graph.create_command("post");
        let scene = graph.create_texture("scene", desc);
        let mut color = cmd.render_pass("scene", |p| {
            p.color_attachment(scene, ColorLoad::Clear(Color::BLACK))
        });
        for name in ["grading", "vignette", "aberration", "FXAA"] {
            let target = graph.create_texture(name, desc);
            color = cmd.render_pass(name, |mut p| {
                let input = p.sample(&color);
                p.color_attachment(target, ColorLoad::Clear(Color::BLACK))
                    .draw_sampled(input)
            });
        }
        graph.export_for(color, TextureUsages::COPY_SRC);
        graph.submit(cmd);
        graph.compile().unwrap()
    });
    let [a, b, c, d, e] = plan.tasks() else {
        panic!("no extra work")
    };
    let [a, b, c, d, e] = [a, b, c, d, e].map(|task| plan.binding(task.output).unwrap());
    assert_ne!(a, b);
    assert_eq!([c, d, e], [a, b, a]);
    assert_eq!(plan.physical_textures().len(), 2);
    assert_eq!(plan.memory().peak_textures, 2);
    assert_eq!(plan.memory().allocated_bytes, 33_177_600);
    assert_eq!(plan.memory().peak_bytes, 33_177_600);
    for physical in plan.physical_textures() {
        let mut expected = TextureUsages::SAMPLE | TextureUsages::COLOR_ATTACHMENT;
        if TextureBinding::Transient(physical.id) == e {
            expected |= TextureUsages::COPY_SRC;
        }
        assert_eq!(physical.usages, expected);
    }
}

#[test]
fn compressed_blocks_cannot_back_a_color_attachment() {
    let desc = TextureDesc::d2([8, 8], TextureFormat::Bc1RgbaUnorm).unwrap();
    let result = GraphicsGraph::scope(|mut graph| {
        let mut cmd = graph.create_command("scene");
        let color = graph.create_texture("compressed", desc);
        let color = cmd.render_pass("Opaque", |p| {
            p.color_attachment(color, ColorLoad::Clear(Color::BLACK))
        });
        graph.submit(cmd);
        graph.export(color);
        graph.compile()
    });
    assert!(matches!(
        result,
        Err(RecordingError::InvalidColorTarget {
            format: TextureFormat::Bc1RgbaUnorm,
            ..
        })
    ));
}

#[test]
fn retained_export_and_same_task_inputs_cannot_be_recycled() {
    let desc = TextureDesc::d2([8, 8], TextureFormat::Rgba8Unorm).unwrap();
    let plan = GraphicsGraph::scope(|mut graph| {
        let mut cmd = graph.create_command("capture");
        let base = graph.create_texture("base", desc);
        let base = cmd.render_pass("scene", |p| {
            p.color_attachment(base, ColorLoad::Clear(Color::BLACK))
        });
        let capture = cmd.copy_texture("capture", &base, graph.create_texture("capture", desc));
        let next = cmd.copy_texture("next", &base, graph.create_texture("next", desc));
        graph.order_before(capture.producer().unwrap(), next.producer().unwrap());
        graph.export(capture);
        graph.present(next);
        graph.submit(cmd);
        graph.compile().unwrap()
    });

    let [base, capture, next] = plan.tasks() else {
        panic!("expected two copies")
    };
    let [base, capture, next] =
        [base, capture, next].map(|task| plan.binding(task.output).unwrap());
    assert_ne!(base, capture);
    assert_ne!(base, next);
    assert_ne!(capture, next);
    assert_eq!(plan.memory().peak_textures, 3);
    assert_eq!(plan.memory().peak_bytes, 768);
}

#[test]
fn overwrite_after_a_gap_can_rebind_and_merge_copy_and_render_usages() {
    let desc = TextureDesc::d2([8, 8], TextureFormat::Rgba8Unorm).unwrap();
    let plan = GraphicsGraph::scope(|mut graph| {
        let mut cmd = graph.create_command("layers");
        let target = graph.create_texture("layers", desc);
        let old = cmd.render_pass("old", |p| {
            p.color_attachment(target, ColorLoad::Clear(Color::BLACK))
        });
        graph.mark_side_effect(old.producer().unwrap());
        let source = graph.import_texture("input", desc, TextureUsages::COPY_SRC);
        let export = cmd.copy_texture("capture", &source, graph.create_texture("capture", desc));
        let before = old.producer().unwrap();
        let between = export.producer().unwrap();
        let new = cmd.render_pass("replace", |p| {
            p.color_attachment(old, ColorLoad::Clear(Color::WHITE))
        });
        graph.order_before(before, between);
        graph.order_before(between, new.producer().unwrap());
        graph.export(export);
        graph.present(new);
        graph.submit(cmd);
        graph.compile().unwrap()
    });
    let [old, capture, new] = plan.tasks() else {
        panic!("expected three retained tasks")
    };
    assert_eq!(old.output.texture, new.output.texture);
    assert_eq!(plan.binding(old.output), plan.binding(capture.output));
    assert_ne!(plan.binding(new.output), plan.binding(capture.output));
    assert_eq!(plan.physical_textures().len(), 2);
    let Some(TextureBinding::Transient(id)) = plan.binding(capture.output) else {
        panic!("capture must use graph-owned storage")
    };
    let storage = plan.physical_texture(id).unwrap();
    assert_eq!(
        storage.usages,
        TextureUsages::COLOR_ATTACHMENT | TextureUsages::COPY_DST
    );
}

#[test]
fn equal_byte_counts_do_not_make_shapes_or_formats_interchangeable() {
    let plan = GraphicsGraph::scope(|mut graph| {
        let mut cmd = graph.create_command("independent");
        for (size, format) in [
            ([8, 8], TextureFormat::Rgba8Unorm),
            ([8, 8], TextureFormat::Rgba8UnormSrgb),
            ([16, 4], TextureFormat::Rgba8Unorm),
        ] {
            let target = graph.create_texture("temp", TextureDesc::d2(size, format).unwrap());
            let target = cmd.render_pass("render", |p| {
                p.color_attachment(target, ColorLoad::Clear(Color::BLACK))
            });
            graph.mark_side_effect(target.producer().unwrap());
        }
        graph.submit(cmd);
        graph.compile().unwrap()
    });
    assert_eq!(plan.physical_textures().len(), 3);
    assert_eq!(
        plan.memory(),
        TextureMemory {
            allocated_bytes: 768,
            peak_textures: 1,
            peak_bytes: 256
        }
    );
}

#[test]
fn imported_storage_survives_a_culled_predecessor_and_rejects_missing_host_usage() {
    let compile = |available| {
        GraphicsGraph::scope(|mut graph| {
            let mut cmd = graph.create_command("external");
            let desc = TextureDesc::d2([4, 8], TextureFormat::Rgba8Unorm).unwrap();
            let color = graph.import_texture("color", desc, available);
            let color = cmd.render_pass("dead", |p| p.color_attachment(color, ColorLoad::Load));
            let color = cmd.render_pass("clear", |p| {
                p.color_attachment(color, ColorLoad::Clear(Color::BLACK))
            });
            graph.export_for(color, TextureUsages::SAMPLE);
            graph.submit(cmd);
            graph.compile()
        })
    };
    assert!(matches!(
        compile(TextureUsages::COLOR_ATTACHMENT),
        Err(RecordingError::MissingTextureUsage {
            usage: TextureUse::Export,
            required: TextureUsages::SAMPLE,
            ..
        })
    ));
    let plan = compile(TextureUsages::COLOR_ATTACHMENT | TextureUsages::SAMPLE).unwrap();
    let [clear] = plan.tasks() else {
        panic!("only clear is live")
    };
    assert_eq!(plan.binding(clear.previous), None);
    assert_eq!(
        plan.binding(clear.output),
        Some(TextureBinding::Imported(clear.output.texture))
    );
    assert!(plan.physical_textures().is_empty());
    assert_eq!(plan.memory(), TextureMemory::default());
}
