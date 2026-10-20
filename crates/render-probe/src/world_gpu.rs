//! Diagnostic native GPU rendering of owned original world triangles.
//! Camera, lighting and material are explicitly authored diagnostic choices.
use crate::{Result, sha256, world_mesh::OwnedWorldGeometry, world_submission::OwnedDrawBatch};
use wgpu::util::DeviceExt;

const SHADER: &str = r#"
struct Output { @builtin(position) clip:vec4<f32>, @location(0) world:vec3<f32> };
@vertex fn vs(@location(0) clip:vec3<f32>, @location(1) world:vec3<f32>)->Output {
    var out:Output; out.clip=vec4<f32>(clip,1.0); out.world=world; return out;
}
@fragment fn fs(in:Output)->@location(0) vec4<f32> {
    let derivative_normal=cross(dpdx(in.world),dpdy(in.world));
    let normal=derivative_normal/max(length(derivative_normal),0.000001);
    let light=0.25+0.75*abs(dot(normal,normalize(vec3<f32>(0.4,0.8,0.3))));
    return vec4<f32>(vec3<f32>(0.67,0.73,0.78)*light,1.0);
}
"#;
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}
fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| a[i] - b[i])
}
fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn unit(v: [f32; 3]) -> [f32; 3] {
    let n = dot(v, v).sqrt();
    v.map(|x| x / n)
}
#[derive(Debug, serde::Serialize)]
pub struct DiagnosticCamera {
    pub center: [f32; 3],
    pub eye: [f32; 3],
    pub right: [f32; 3],
    pub up: [f32; 3],
    pub forward: [f32; 3],
    pub horizontal_half_extent: f32,
    pub vertical_half_extent: f32,
    pub depth_extent: f32,
    pub width: u32,
    pub height: u32,
}
impl DiagnosticCamera {
    /// Fit a diagnostic orthographic view to the recovered world-coordinate
    /// positions. This neither recovers nor substitutes for the game's camera.
    pub fn fit(geometry: &[OwnedWorldGeometry], width: u32, height: u32) -> Result<Self> {
        if width == 0 || height == 0 || width > 4096 || height > 4096 {
            return Err("invalid diagnostic viewport".into());
        }
        let mut lo = [f32::INFINITY; 3];
        let mut hi = [f32::NEG_INFINITY; 3];
        let mut count = 0;
        for p in geometry
            .iter()
            .flat_map(|g| &g.meshes)
            .flat_map(|m| &m.positions)
        {
            if p.iter().any(|v| !v.is_finite()) {
                return Err("nonfinite diagnostic world position".into());
            }
            count += 1;
            for i in 0..3 {
                lo[i] = lo[i].min(p[i]);
                hi[i] = hi[i].max(p[i]);
            }
        }
        if count == 0 || count > 1_000_000 {
            return Err("diagnostic vertex count invalid".into());
        }
        let center = std::array::from_fn(|i| (lo[i] + hi[i]) * 0.5);
        let radius = dot(sub(hi, lo), sub(hi, lo)).sqrt() * 0.5;
        if !radius.is_finite() || radius <= 0. {
            return Err("diagnostic world bounds degenerate".into());
        }
        let forward = unit([-1., -0.85, -1.]);
        let right = unit(cross(forward, [0., 1., 0.]));
        let up = cross(right, forward);
        let eye = std::array::from_fn(|i| center[i] - forward[i] * radius * 2.5);
        let mut horizontal = 0f32;
        let mut vertical = 0f32;
        for p in geometry
            .iter()
            .flat_map(|g| &g.meshes)
            .flat_map(|m| &m.positions)
        {
            let relative = sub(*p, center);
            horizontal = horizontal.max(dot(relative, right).abs());
            vertical = vertical.max(dot(relative, up).abs());
        }
        let aspect = width as f32 / height as f32;
        let vertical_half_extent = (vertical.max(horizontal / aspect) * 1.08).max(0.001);
        Ok(Self {
            center,
            eye,
            right,
            up,
            forward,
            horizontal_half_extent: vertical_half_extent * aspect,
            vertical_half_extent,
            depth_extent: radius * 5.,
            width,
            height,
        })
    }
    pub fn project(&self, p: [f32; 3]) -> [f32; 3] {
        [
            dot(sub(p, self.center), self.right) / self.horizontal_half_extent,
            dot(sub(p, self.center), self.up) / self.vertical_half_extent,
            dot(sub(p, self.eye), self.forward) / self.depth_extent,
        ]
    }
}

pub fn render_diagnostic(
    geometry: &[OwnedWorldGeometry],
    backend: &str,
    width: u32,
    height: u32,
) -> Result<(Vec<u8>, serde_json::Value)> {
    render_selected(geometry, None, backend, width, height)
}

/// Render previously captured selections with the existing diagnostic camera
/// and neutral material. Exact resource identities and draw order are retained.
/// This is not original shader/camera state or proof of a game-driven frame.
pub fn render_submission_diagnostic(
    geometry: &[OwnedWorldGeometry],
    batches: &[OwnedDrawBatch],
    backend: &str,
    width: u32,
    height: u32,
) -> Result<(Vec<u8>, serde_json::Value)> {
    render_selected(geometry, Some(batches), backend, width, height)
}

#[derive(Debug, serde::Serialize)]
struct Draw {
    mesh: usize,
    first_index: u32,
    index_count: u32,
}

fn render_selected(
    geometry: &[OwnedWorldGeometry],
    batches: Option<&[OwnedDrawBatch]>,
    backend: &str,
    width: u32,
    height: u32,
) -> Result<(Vec<u8>, serde_json::Value)> {
    let camera = DiagnosticCamera::fit(geometry, width, height)?;
    let mut total = 0usize;
    for m in geometry.iter().flat_map(|g| &g.meshes) {
        total = total
            .checked_add(m.indices.len())
            .ok_or("diagnostic index budget overflow")?;
        if total > 3_000_000 || m.indices.iter().any(|i| *i as usize >= m.positions.len()) {
            return Err("invalid diagnostic indices".into());
        }
        for d in &m.draws {
            if d.index_count == 0
                || d.index_count % 3 != 0
                || (d.first_index as usize)
                    .checked_add(d.index_count as usize)
                    .is_none_or(|end| end > m.indices.len())
            {
                return Err("invalid diagnostic draw range".into());
            }
        }
    }
    let mut draws = Vec::new();
    if let Some(batches) = batches {
        if batches.len() > 65_536 {
            return Err("diagnostic batch limit exceeded".into());
        }
        let meshes: Vec<_> = geometry
            .iter()
            .flat_map(|g| g.meshes.iter().map(move |m| (g, m)))
            .collect();
        for batch in batches {
            let mut matches = meshes.iter().enumerate().filter(|(_, (g, m))| {
                g.arena_id == batch.identity.arena_id
                    && g.arena_sha256 == batch.identity.arena_sha256
                    && m.dictionary_index == batch.identity.dictionary_index
                    && m.vertex_sha256 == batch.identity.vertex_sha256
                    && m.index_sha256 == batch.identity.index_sha256
            });
            let (index, (_, mesh)) = matches.next().ok_or("captured mesh identity not found")?;
            if matches.next().is_some() {
                return Err("captured mesh identity is ambiguous".into());
            }
            if draws.len().saturating_add(batch.draws.len()) > 65_536 {
                return Err("diagnostic draw limit exceeded".into());
            }
            for draw in &batch.draws {
                if draw.index_count == 0
                    || !draw.index_count.is_multiple_of(3)
                    || draw
                        .first_index
                        .checked_add(draw.index_count)
                        .is_none_or(|end| end as usize > mesh.indices.len())
                {
                    return Err("captured draw exceeds owned triangle indices".into());
                }
                draws.push(Draw {
                    mesh: index,
                    first_index: draw.first_index,
                    index_count: draw.index_count,
                });
            }
        }
    } else {
        for (index, mesh) in geometry.iter().flat_map(|g| &g.meshes).enumerate() {
            for draw in &mesh.draws {
                draws.push(Draw {
                    mesh: index,
                    first_index: draw.first_index,
                    index_count: draw.index_count,
                });
            }
        }
    }
    if draws.is_empty() {
        return Err("diagnostic selection contains no draws".into());
    }
    pollster::block_on(render_async(geometry, &draws, batches, backend, &camera))
}
async fn render_async(
    geometry: &[OwnedWorldGeometry],
    draws: &[Draw],
    batches: Option<&[OwnedDrawBatch]>,
    backend: &str,
    camera: &DiagnosticCamera,
) -> Result<(Vec<u8>, serde_json::Value)> {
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
            label: Some("Skate 2 diagnostic world geometry"),
            ..Default::default()
        })
        .await
        .map_err(|e| e.to_string())?;
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("diagnostic world normals, not original shader"),
        source: wgpu::ShaderSource::Wgsl(SHADER.into()),
    });
    let attributes = wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x3];
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("original geometry diagnostic opaque pass"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: 24,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &attributes,
            })],
        },
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba8Unorm,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    let extent = wgpu::Extent3d {
        width: camera.width,
        height: camera.height,
        depth_or_array_layers: 1,
    };
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("private world geometry output"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let depth = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("diagnostic world depth"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    let mut provenance = Vec::new();
    for g in geometry {
        for m in &g.meshes {
            let mut v = Vec::with_capacity(m.positions.len() * 24);
            for p in &m.positions {
                for value in camera.project(*p).into_iter().chain(*p) {
                    v.extend(value.to_le_bytes());
                }
            }
            let mut ix = Vec::with_capacity(m.indices.len() * 2 + 2);
            for i in &m.indices {
                ix.extend(i.to_le_bytes());
            }
            while ix.len() % 4 != 0 {
                ix.push(0);
            }
            vertices.push(
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("owned world positions and diagnostic projection"),
                    contents: &v,
                    usage: wgpu::BufferUsages::VERTEX,
                }),
            );
            indices.push(
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("owned original triangle indices"),
                    contents: &ix,
                    usage: wgpu::BufferUsages::INDEX,
                }),
            );
            provenance.push(serde_json::json!({"arena_id":g.arena_id,"arena_sha256":g.arena_sha256,"mesh_dictionary_index":m.dictionary_index,"vertex_sha256":m.vertex_sha256,"index_sha256":m.index_sha256,"vertices":m.positions.len(),"indices":m.indices.len(),"draws":m.draws,"material_reference":m.material.reference,"material_properties":m.material.properties,"projected_vertex_sha256":sha256(&v),"gpu_index_sha256":sha256(&ix)}));
        }
    }
    let row_stride = (camera.width * 4).div_ceil(256) * 256;
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("world diagnostic readback"),
        size: row_stride as u64 * camera.height as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    let view = target.create_view(&Default::default());
    let depth_view = depth.create_view(&Default::default());
    {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("actual Training Facility geometry with diagnostic camera/material"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 12. / 255.,
                        g: 16. / 255.,
                        b: 22. / 255.,
                        a: 1.,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        pass.set_pipeline(&pipeline);
        for draw in draws {
            pass.set_vertex_buffer(0, vertices[draw.mesh].slice(..));
            pass.set_index_buffer(indices[draw.mesh].slice(..), wgpu::IndexFormat::Uint16);
            pass.draw_indexed(
                draw.first_index..draw.first_index + draw.index_count,
                0,
                0..1,
            );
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
                bytes_per_row: Some(row_stride),
                rows_per_image: Some(camera.height),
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
    if let Some(error) = scope.pop().await {
        return Err(error.to_string());
    }
    let mapped = staging
        .slice(..)
        .get_mapped_range()
        .map_err(|e| e.to_string())?;
    let mut rgba = Vec::new();
    for row in mapped.chunks_exact(row_stride as usize) {
        rgba.extend_from_slice(&row[..camera.width as usize * 4]);
    }
    drop(mapped);
    staging.unmap();
    let changed = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|p| **p != [12, 16, 22, 255])
        .count();
    if changed == 0 {
        return Err("world diagnostic produced no visible geometry".into());
    }
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, camera.width, camera.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer.write_image_data(&rgba).map_err(|e| e.to_string())?;
    }
    let report = serde_json::json!({"schema_version":2,"status":"native-world-geometry-diagnostic","adapter":info.name,"vendor_id":info.vendor,"device_id":info.device,"driver":info.driver,"driver_info":info.driver_info,"backend":format!("{:?}",info.backend),"width":camera.width,"height":camera.height,"camera":camera,"camera_source":"authored orthographic fit to recovered world positions; Y-up is a diagnostic choice","material_source":"authored opaque neutral material and screen-derivative flat lighting; original material records preserved but not applied","culling":"disabled; original winding/cull state unverified","draw_order":if batches.is_some(){"captured batch order; producer provenance supplied by caller"}else{"resource dictionary order, not original game submission"},"meshes":vertices.len(),"vertices":geometry.iter().flat_map(|g|&g.meshes).map(|m|m.positions.len()).sum::<usize>(),"triangles":draws.iter().map(|d|u64::from(d.index_count)/3).sum::<u64>(),"draws":draws.len(),"selected_draws":draws,"captured_batches":batches,"provenance":provenance,"shader_sha256":sha256(SHADER.as_bytes()),"pixels_different_from_background":changed,"rgba_sha256":sha256(&rgba),"png_sha256":sha256(&png),"game_driven_frame":false,"original_shader_parity":false,"playable":false,"performance_measured":false});
    Ok((png, report))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn projection_has_explicit_depth_and_screen_convention() {
        let c = DiagnosticCamera {
            center: [0., 0., 0.],
            eye: [0., 0., -10.],
            right: [1., 0., 0.],
            up: [0., 1., 0.],
            forward: [0., 0., 1.],
            horizontal_half_extent: 2.,
            vertical_half_extent: 1.,
            depth_extent: 20.,
            width: 640,
            height: 320,
        };
        assert_eq!(c.project([2., 1., 0.]), [1., 1., 0.5]);
        assert_eq!(c.project([-2., -1., 10.]), [-1., -1., 1.]);
        assert!(DiagnosticCamera::fit(&[], 640, 480).is_err());
        assert!(DiagnosticCamera::fit(&[], 0, 480).is_err());
    }
}
