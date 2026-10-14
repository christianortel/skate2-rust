//! Experimental offscreen rendering of recovered UI triangles, not game boot.
use crate::{Result, sha256, ui_assets::UiScene};
use wgpu::util::DeviceExt;

const SHADER: &str = r#"
struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
};
@vertex fn vs(@location(0) position:vec2<f32>,@location(1) uv:vec2<f32>,@location(2) color:vec4<f32>)->VertexOutput {
    var out:VertexOutput;
    out.position=vec4<f32>(position,0.0,1.0);out.uv=uv;out.color=color;return out;
}
@group(0) @binding(0) var image:texture_2d<f32>;
@group(0) @binding(1) var image_sampler:sampler;
@fragment fn fs(in:VertexOutput)->@location(0) vec4<f32> {return textureSample(image,image_sampler,in.uv)*in.color;}
"#;

pub fn render(scene: &UiScene, backend: &str) -> Result<(Vec<u8>, serde_json::Value)> {
    validate(scene)?;
    pollster::block_on(render_async(scene, backend))
}
fn validate(scene: &UiScene) -> Result<()> {
    if scene.format != "skate2-ui-asset-pass-v1"
        || scene.width == 0
        || scene.height == 0
        || scene.width > 4096
        || scene.height > 4096
        || scene.draws.len() > 65536
        || scene.textures.len() > 4096
    {
        return Err("invalid or oversized experimental UI scene".into());
    }
    let mut size = 0usize;
    let mut vertices = 0usize;
    for texture in &scene.textures {
        let expected = (texture.width as usize)
            .checked_mul(texture.height as usize)
            .and_then(|v| v.checked_mul(4))
            .ok_or("texture size overflow")?;
        size += expected;
        if texture.width == 0
            || texture.height == 0
            || texture.width > 4096
            || texture.height > 4096
            || size > crate::MAX_DECODED
            || texture.rgba.len() != expected
            || sha256(&texture.rgba) != texture.rgba_sha256
        {
            return Err("invalid texture dimensions/bytes/hash".into());
        }
    }
    for draw in &scene.draws {
        vertices += draw.vertices.len();
        if draw.vertices.is_empty()
            || !draw.vertices.len().is_multiple_of(3)
            || vertices > 1_000_000
            || draw.texture.is_some_and(|t| t >= scene.textures.len())
            || draw.color.iter().any(|f| !f.is_finite())
            || draw
                .vertices
                .iter()
                .any(|v| v.position.iter().chain(&v.uv).any(|f| !f.is_finite()))
        {
            return Err("invalid UI triangles, color or texture reference".into());
        }
    }
    if vertices == 0 {
        return Err("no recovered triangles to render".into());
    }
    Ok(())
}
async fn render_async(scene: &UiScene, backend: &str) -> Result<(Vec<u8>, serde_json::Value)> {
    let started = std::time::Instant::now();
    let started_unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis();
    let backends = match backend {
        "vulkan" => wgpu::Backends::VULKAN,
        "dx12" => wgpu::Backends::DX12,
        _ => return Err("choose explicit vulkan or dx12 backend".into()),
    };
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = backends;
    let instance = wgpu::Instance::new(descriptor);
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            compatible_surface: None,
            ..Default::default()
        })
        .await
        .map_err(|e| e.to_string())?;
    let info = adapter.get_info();
    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor {
            label: Some("Skate 2 asset pass"),
            ..Default::default()
        })
        .await
        .map_err(|e| e.to_string())?;
    let error_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("experimental textured UI; parity unproven"),
        source: wgpu::ShaderSource::Wgsl(SHADER.into()),
    });
    let attributes = wgpu::vertex_attr_array![0=>Float32x2,1=>Float32x2,2=>Float32x4];
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("experimental UI alpha pass"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: 32,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &attributes,
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba8Unorm,
                blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    let extent = wgpu::Extent3d {
        width: scene.width,
        height: scene.height,
        depth_or_array_layers: 1,
    };
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("private UI output"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let mut views = Vec::new();
    for texture in &scene.textures {
        views.push(upload(
            &device,
            &queue,
            texture.width,
            texture.height,
            &texture.rgba,
        ));
    }
    // Solid GEO units carry recovered colors. A neutral texel makes the same
    // generic shader implement their color equation; geometry is never created.
    views.push(upload(&device, &queue, 1, 1, &[255; 4]));
    let mut buffers = Vec::new();
    let mut groups = Vec::new();
    for draw in &scene.draws {
        let mut bytes = Vec::with_capacity(draw.vertices.len() * 32);
        for vertex in &draw.vertices {
            let values = [
                vertex.position[0] / scene.width as f32 * 2. - 1.,
                1. - vertex.position[1] / scene.height as f32 * 2.,
                vertex.uv[0],
                vertex.uv[1],
                draw.color[0],
                draw.color[1],
                draw.color[2],
                draw.color[3],
            ];
            for value in values {
                bytes.extend(value.to_le_bytes());
            }
        }
        buffers.push(
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("recovered GEO vertices"),
                contents: &bytes,
                usage: wgpu::BufferUsages::VERTEX,
            }),
        );
        let address = if draw.wrapped {
            wgpu::AddressMode::Repeat
        } else {
            wgpu::AddressMode::ClampToEdge
        };
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("experimental linear sampling"),
            address_mode_u: address,
            address_mode_v: address,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        groups.push(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("recovered RX2 resource"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(
                        &views[draw.texture.unwrap_or(scene.textures.len())],
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        }));
    }
    let stride = (scene.width * 4).div_ceil(256) * 256;
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("private readback"),
        size: stride as u64 * scene.height as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    let view = target.create_view(&Default::default());
    let bg = scene.background_argb;
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("recovered Skate 2 asset pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: ((bg >> 16) & 255) as f64 / 255.,
                        g: ((bg >> 8) & 255) as f64 / 255.,
                        b: (bg & 255) as f64 / 255.,
                        a: (bg >> 24) as f64 / 255.,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        for (i, draw) in scene.draws.iter().enumerate() {
            pass.set_bind_group(0, &groups[i], &[]);
            pass.set_vertex_buffer(0, buffers[i].slice(..));
            pass.draw(0..draw.vertices.len() as u32, 0..1);
        }
    }
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &target,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: Some(scene.height),
            },
        },
        extent,
    );
    let submission = queue.submit([encoder.finish()]);
    let (sender, receiver) = std::sync::mpsc::channel();
    staging
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
    device
        .poll(wgpu::PollType::Wait {
            submission_index: Some(submission),
            timeout: Some(std::time::Duration::from_secs(30)),
        })
        .map_err(|e| e.to_string())?;
    receiver
        .recv_timeout(std::time::Duration::from_secs(5))
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    if let Some(error) = error_scope.pop().await {
        return Err(error.to_string());
    }
    let mapped = staging
        .slice(..)
        .get_mapped_range()
        .map_err(|e| e.to_string())?;
    let mut rgba = Vec::with_capacity((scene.width * scene.height * 4) as usize);
    for row in mapped.chunks_exact(stride as usize) {
        rgba.extend_from_slice(&row[..scene.width as usize * 4]);
    }
    drop(mapped);
    staging.unmap();
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, scene.width, scene.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer.write_image_data(&rgba).map_err(|e| e.to_string())?;
    }
    let background = [
        ((bg >> 16) & 255) as u8,
        ((bg >> 8) & 255) as u8,
        (bg & 255) as u8,
        (bg >> 24) as u8,
    ];
    let changed = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| **p != background)
        .count();
    let draw_provenance:Vec<_>=scene.draws.iter().map(|d|Ok(serde_json::json!({"character":d.character,"instance_path":d.instance_path,"source_kind":if d.source_kind.is_empty(){"GEO"}else{&d.source_kind},"geo_shape_offset":if d.source_kind=="bitmap-font-glyph"{None}else{Some(d.shape_offset)},"geo_unit_offset":if d.source_kind=="bitmap-font-glyph"{None}else{Some(d.unit_offset)},"font_glyph_id":if d.source_kind=="bitmap-font-glyph"{Some(d.unit_offset)}else{None},"apt_placement_offsets":d.placement_offsets,"matrix":d.world_matrix,"texture":d.texture,"vertices_sha256":sha256(&serde_json::to_vec(&d.vertices).map_err(|e|e.to_string())?),"draw_sha256":sha256(&serde_json::to_vec(d).map_err(|e|e.to_string())?)}))).collect::<Result<_>>()?;
    let texture_provenance:Vec<_>=scene.textures.iter().map(|t|serde_json::json!({"name":t.name,"source_offset":t.source_offset,"raw_sha256":t.source_sha256,"rgba_sha256":t.rgba_sha256,"width":t.width,"height":t.height})).collect();
    let report = serde_json::json!({"status":"experimental-native-ui-asset-pass","adapter":info.name,"vendor_id":info.vendor,"device_id":info.device,"driver":info.driver,"driver_info":info.driver_info,"backend":format!("{:?}",info.backend),"device_type":format!("{:?}",info.device_type),"width":scene.width,"height":scene.height,"viewport_source":"authored APT root stage dimensions, not a live captured guest viewport","frame":scene.frame,"draws":scene.draws.len(),"triangles":scene.draws.iter().map(|d|d.vertices.len()/3).sum::<usize>(),"draw_provenance":draw_provenance,"texture_provenance":texture_provenance,"inputs_sha256":scene.inputs_sha256,"experimental_wgsl_sha256":sha256(SHADER.as_bytes()),"pixels_different_from_background":changed,"rgba_sha256":sha256(&rgba),"png_sha256":sha256(&png),"unresolved":scene.unresolved,"assumptions":scene.assumptions,"original_frame_parity":false,"full_game_boot":false,"performance_measured":false,"started_unix_ms":started_unix_ms,"one_shot_total_ms":started.elapsed().as_secs_f64()*1000.,"time_scope":"one-shot device initialization, shader/pipeline compilation, uploads, submission, readback and PNG encoding; not frame time, GPU timestamp or sustained performance"});
    let mut report = report;
    report["text_layout"] = serde_json::to_value(&scene.text_layout).map_err(|e| e.to_string())?;
    Ok((png, report))
}
fn upload(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    width: u32,
    height: u32,
    bytes: &[u8],
) -> wgpu::TextureView {
    let extent = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("decoded RX2 base mip"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        bytes,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        extent,
    );
    texture.create_view(&Default::default())
}
