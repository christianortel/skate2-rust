//! Native GPU resources for the recovered three-texture world-program interface.
//!
//! Shader code, decoded attributes, original constant registers, sampler state,
//! raster state and draw selections are supplied by the caller. This module
//! neither chooses a camera/material nor implements a console GPU service.
use crate::{MAX_DECODED, Result, sha256, world_mesh::OwnedMesh, world_submission::OwnedDrawBatch};
use std::{num::NonZeroU64, sync::Arc};
use wgpu::util::DeviceExt;

pub struct ProgramSource<'a> {
    pub vertex_wgsl: &'a str,
    pub fragment_wgsl: &'a str,
    pub vertex_sha256: &'a str,
    pub fragment_sha256: &'a str,
    pub vertex_entry: &'a str,
    pub fragment_entry: &'a str,
}

/// Host-order bits of the original stage register files. No implicit matrix
/// transpose, camera transform, gamma conversion or lighting value is applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Constants {
    pub vertex: [u32; 32],
    pub pixel: [u32; 20],
}
impl Constants {
    pub fn from_big_endian(vertex: &[u8], pixel: &[u8]) -> Result<Self> {
        if vertex.len() != 128 || pixel.len() != 80 {
            return Err("world program requires 128 vertex and 80 pixel constant bytes".into());
        }
        let value = Self {
            vertex: std::array::from_fn(|i| {
                u32::from_be_bytes(vertex[i * 4..i * 4 + 4].try_into().unwrap())
            }),
            pixel: std::array::from_fn(|i| {
                u32::from_be_bytes(pixel[i * 4..i * 4 + 4].try_into().unwrap())
            }),
        };
        value.validate()?;
        Ok(value)
    }
    fn validate(&self) -> Result<()> {
        if self
            .vertex
            .iter()
            .chain(&self.pixel)
            .any(|v| !f32::from_bits(*v).is_finite())
        {
            return Err("world program constants contain nonfinite values".into());
        }
        Ok(())
    }
}
fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn error_scopes(device: &wgpu::Device) -> [wgpu::ErrorScopeGuard; 3] {
    [
        device.push_error_scope(wgpu::ErrorFilter::OutOfMemory),
        device.push_error_scope(wgpu::ErrorFilter::Internal),
        device.push_error_scope(wgpu::ErrorFilter::Validation),
    ]
}
async fn check_scopes(scopes: [wgpu::ErrorScopeGuard; 3]) -> Result<()> {
    let mut errors = Vec::new();
    for scope in scopes.into_iter().rev() {
        if let Some(error) = scope.pop().await {
            errors.push(error.to_string());
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RasterState {
    pub color_format: wgpu::TextureFormat,
    pub front_face: wgpu::FrontFace,
    pub cull_mode: Option<wgpu::Face>,
    pub depth_compare: wgpu::CompareFunction,
    pub depth_write: bool,
    pub color_write: wgpu::ColorWrites,
}

/// Complete caller-owned state for this bounded triangle-list program family.
/// The caller must derive these values from the actual selected source state
/// and target. This API does not decode title enums or supply missing state.
/// Stencil reference and blend constant are dynamic pass state, so both are
/// retained and reapplied with every encoded draw instead of being inherited.
#[derive(Clone, Debug)]
pub struct NativePipelineState {
    pub color: wgpu::ColorTargetState,
    pub primitive: wgpu::PrimitiveState,
    pub depth_stencil: wgpu::DepthStencilState,
    pub multisample: wgpu::MultisampleState,
    pub stencil_reference: u32,
    pub blend_constant: wgpu::Color,
}
impl NativePipelineState {
    fn validate(&self) -> Result<()> {
        if !matches!(
            self.color.format,
            wgpu::TextureFormat::Rgba8Unorm
                | wgpu::TextureFormat::Rgba8UnormSrgb
                | wgpu::TextureFormat::Bgra8Unorm
                | wgpu::TextureFormat::Bgra8UnormSrgb
        ) || !matches!(
            self.depth_stencil.format,
            wgpu::TextureFormat::Depth32Float | wgpu::TextureFormat::Depth32FloatStencil8
        ) || self.primitive.topology != wgpu::PrimitiveTopology::TriangleList
            || self.primitive.strip_index_format.is_some()
            || self.multisample.count != 1
            || self.multisample.alpha_to_coverage_enabled
            || self.stencil_reference > 255
            || !self.depth_stencil.bias.slope_scale.is_finite()
            || !self.depth_stencil.bias.clamp.is_finite()
            || [
                self.blend_constant.r,
                self.blend_constant.g,
                self.blend_constant.b,
                self.blend_constant.a,
            ]
            .into_iter()
            .any(|value| !value.is_finite() || !(0.0..=1.0).contains(&value))
        {
            return Err("unresolved or unsupported native world pipeline state".into());
        }
        Ok(())
    }
}

/// Explicit native state. There is no inherited/default sampler state here.
#[derive(Clone, Copy, Debug)]
pub struct SamplerState {
    pub address_u: wgpu::AddressMode,
    pub address_v: wgpu::AddressMode,
    pub address_w: wgpu::AddressMode,
    pub min: wgpu::FilterMode,
    pub mag: wgpu::FilterMode,
    pub mip: wgpu::MipmapFilterMode,
    pub anisotropy: u16,
    pub lod_min: f32,
    pub lod_max: f32,
}
pub struct TextureLevel<'a> {
    pub width: u32,
    pub height: u32,
    pub rgba: &'a [u8],
    pub rgba_sha256: &'a str,
}
pub struct TextureInput<'a> {
    pub guid: &'a str,
    pub levels: &'a [TextureLevel<'a>],
    /// Explicit view conversion; decoded RGBA bytes alone do not determine it.
    pub format: wgpu::TextureFormat,
    pub sampler: SamplerState,
}
impl TextureInput<'_> {
    fn validate(&self) -> Result<()> {
        if self.guid.len() != 16
            || !self.guid.bytes().all(|b| b.is_ascii_hexdigit())
            || self.levels.is_empty()
            || self.levels.len() > 15
            || !matches!(
                self.format,
                wgpu::TextureFormat::Rgba8Unorm | wgpu::TextureFormat::Rgba8UnormSrgb
            )
        {
            return Err("invalid texture identity or mip count".into());
        }
        let base = &self.levels[0];
        if base.width == 0 || base.height == 0 || base.width > 4096 || base.height > 4096 {
            return Err("invalid world program texture dimensions".into());
        }
        let mut bytes = 0usize;
        for (i, level) in self.levels.iter().enumerate() {
            if i > 0 && self.levels[i - 1].width == 1 && self.levels[i - 1].height == 1 {
                return Err("texture mip chain continues beyond 1x1".into());
            }
            if level.width != (base.width >> i).max(1) || level.height != (base.height >> i).max(1)
            {
                return Err("texture mip dimensions mismatch".into());
            }
            let expected = (level.width as usize)
                .checked_mul(level.height as usize)
                .and_then(|n| n.checked_mul(4))
                .ok_or("texture byte size overflow")?;
            bytes = bytes
                .checked_add(expected)
                .ok_or("texture budget overflow")?;
            if level.width != (base.width >> i).max(1)
                || level.height != (base.height >> i).max(1)
                || level.rgba.len() != expected
                || sha256(level.rgba) != level.rgba_sha256
                || bytes > MAX_DECODED
            {
                return Err("texture mip extent, digest or budget mismatch".into());
            }
        }
        let s = self.sampler;
        if !s.lod_min.is_finite()
            || !s.lod_max.is_finite()
            || s.lod_min < 0.0
            || s.lod_min > s.lod_max
            || s.lod_max > (self.levels.len() - 1) as f32
            || !(1..=16).contains(&s.anisotropy)
            || (s.anisotropy > 1
                && (s.min != wgpu::FilterMode::Linear
                    || s.mag != wgpu::FilterMode::Linear
                    || s.mip != wgpu::MipmapFilterMode::Linear))
            || [s.address_u, s.address_v, s.address_w].contains(&wgpu::AddressMode::ClampToBorder)
        {
            return Err(
                "sampler state unresolved, unsupported or references unavailable mips".into(),
            );
        }
        Ok(())
    }
}

/// One explicitly decoded vertex: POSITION.xyz, TEXCOORD0.xy, TEXCOORD1.xy.
/// Packed source decoding is the loader's responsibility; this API does not
/// infer a packed format or substitute missing UV attributes.
pub type Vertex = [f32; 7];

pub struct NativeDraw {
    owner: Arc<()>,
    identity: crate::world_submission::MeshIdentity,
    source_mesh: u32,
    source_vertex_buffer: u32,
    source_index_buffer: u32,
    index_count: u32,
    primitive_ranges: Vec<(u32, u32)>,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    constants: [wgpu::Buffer; 3],
    groups: [wgpu::BindGroup; 2],
    pub texture_guids: [String; 3],
    pub vertex_upload_sha256: String,
}

/// Owns reusable GPU resources. The caller retains surface, attachment,
/// viewport, scissor, command ordering and presentation ownership.
pub struct NativeProgram {
    owner: Arc<()>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipeline: wgpu::RenderPipeline,
    layouts: [wgpu::BindGroupLayout; 2],
    stencil_reference: u32,
    blend_constant: wgpu::Color,
}
impl NativeProgram {
    /// Historical component profile: Depth32Float, no stencil/bias/blending.
    /// A live source integration must use `new_with_pipeline_state` with every
    /// value supplied from its proved target and state records.
    pub async fn new(
        device: wgpu::Device,
        queue: wgpu::Queue,
        source: ProgramSource<'_>,
        state: RasterState,
    ) -> Result<Self> {
        Self::new_with_pipeline_state(
            device,
            queue,
            source,
            NativePipelineState {
                color: wgpu::ColorTargetState {
                    format: state.color_format,
                    blend: None,
                    write_mask: state.color_write,
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    front_face: state.front_face,
                    cull_mode: state.cull_mode,
                    ..Default::default()
                },
                depth_stencil: wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(state.depth_write),
                    depth_compare: Some(state.depth_compare),
                    stencil: Default::default(),
                    bias: Default::default(),
                },
                multisample: wgpu::MultisampleState::default(),
                stencil_reference: 0,
                blend_constant: wgpu::Color::TRANSPARENT,
            },
        )
        .await
    }

    /// Build with the actual source-derived target and complete state. This
    /// accepts V4's Depth32FloatStencil8 storage without discarding stencil,
    /// raster bias or blending. No GPU work occurs until state/source checks
    /// pass; driver feature and shader compatibility errors remain errors.
    /// Device/queue generation, source shader translation and attachment
    /// ownership are obligations of the source-bound frontend.
    /// V4's original D24FS8 quantization and alias conversion still require
    /// source proof; accepting Float32/stencil storage is not that proof.
    pub async fn new_with_pipeline_state(
        device: wgpu::Device,
        queue: wgpu::Queue,
        source: ProgramSource<'_>,
        state: NativePipelineState,
    ) -> Result<Self> {
        state.validate()?;
        if source.vertex_wgsl.len() > 1024 * 1024
            || source.fragment_wgsl.len() > 1024 * 1024
            || sha256(source.vertex_wgsl.as_bytes()) != source.vertex_sha256
            || sha256(source.fragment_wgsl.as_bytes()) != source.fragment_sha256
            || source.vertex_entry.is_empty()
            || source.fragment_entry.is_empty()
        {
            return Err("world program source identity or color format invalid".into());
        }
        let scopes = error_scopes(&device);
        let mut constants = Vec::new();
        for (binding, size, visibility) in [
            (0, 128, wgpu::ShaderStages::VERTEX),
            (1, 80, wgpu::ShaderStages::FRAGMENT),
            (2, 16, wgpu::ShaderStages::FRAGMENT),
        ] {
            constants.push(wgpu::BindGroupLayoutEntry {
                binding,
                visibility,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: NonZeroU64::new(size),
                },
                count: None,
            });
        }
        let mut textures = Vec::new();
        for i in 0..3 {
            textures.push(wgpu::BindGroupLayoutEntry {
                binding: i * 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            });
            textures.push(wgpu::BindGroupLayoutEntry {
                binding: i * 2 + 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            });
        }
        let layouts = [
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("original registers and explicit native alpha state"),
                entries: &constants,
            }),
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("original three texture slots"),
                entries: &textures,
            }),
        ];
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("bounded world program layout"),
            bind_group_layouts: &[Some(&layouts[0]), Some(&layouts[1])],
            immediate_size: 0,
        });
        let vertex = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("caller-supplied recovered vertex program"),
            source: wgpu::ShaderSource::Wgsl(source.vertex_wgsl.into()),
        });
        let fragment = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("caller-supplied recovered fragment program"),
            source: wgpu::ShaderSource::Wgsl(source.fragment_wgsl.into()),
        });
        let attributes = wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x2,2=>Float32x2];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("native recovered world program"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &vertex,
                entry_point: Some(source.vertex_entry),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: 28,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &attributes,
                })],
            },
            primitive: state.primitive,
            depth_stencil: Some(state.depth_stencil),
            multisample: state.multisample,
            fragment: Some(wgpu::FragmentState {
                module: &fragment,
                entry_point: Some(source.fragment_entry),
                compilation_options: Default::default(),
                targets: &[Some(state.color)],
            }),
            multiview_mask: None,
            cache: None,
        });
        check_scopes(scopes).await?;
        Ok(Self {
            owner: Arc::new(()),
            device,
            queue,
            pipeline,
            layouts,
            stencil_reference: state.stencil_reference,
            blend_constant: state.blend_constant,
        })
    }

    pub async fn prepare_draw(
        &self,
        mesh: &OwnedMesh,
        batch: &OwnedDrawBatch,
        vertices: &[Vertex],
        constants: &Constants,
        alpha_test: Option<u8>,
        textures: [TextureInput<'_>; 3],
    ) -> Result<NativeDraw> {
        validate_mesh(mesh, batch, vertices)?;
        constants.validate()?;
        for texture in &textures {
            texture.validate()?;
        }
        let texture_bytes = textures
            .iter()
            .flat_map(|t| t.levels)
            .try_fold(0usize, |sum, l| sum.checked_add(l.rgba.len()))
            .ok_or("texture aggregate size overflow")?;
        if texture_bytes > MAX_DECODED {
            return Err("world program aggregate texture budget exceeded".into());
        }
        let scopes = error_scopes(&self.device);
        let packed: Vec<u8> = vertices
            .iter()
            .flatten()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let indices: Vec<u8> = mesh.indices.iter().flat_map(|v| v.to_le_bytes()).collect();
        let vb = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("decoded original vertex attributes"),
                contents: &packed,
                usage: wgpu::BufferUsages::VERTEX,
            });
        let ib = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("original mesh indices"),
                contents: &indices,
                usage: wgpu::BufferUsages::INDEX,
            });
        let buffers = [
            words(&constants.vertex),
            words(&constants.pixel),
            alpha_bytes(alpha_test),
        ];
        let uniform_buffers = buffers.map(|b| {
            self.device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("explicit world program constants"),
                    contents: &b,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                })
        });
        let entries: Vec<_> = uniform_buffers
            .iter()
            .enumerate()
            .map(|(i, b)| wgpu::BindGroupEntry {
                binding: i as u32,
                resource: b.as_entire_binding(),
            })
            .collect();
        let uniform_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("world program constants"),
            layout: &self.layouts[0],
            entries: &entries,
        });
        let mut views = Vec::new();
        let mut samplers = Vec::new();
        for input in &textures {
            let first = &input.levels[0];
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some(input.guid),
                size: wgpu::Extent3d {
                    width: first.width,
                    height: first.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: input.levels.len() as u32,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: input.format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            for (i, level) in input.levels.iter().enumerate() {
                self.queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &texture,
                        mip_level: i as u32,
                        origin: wgpu::Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    level.rgba,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(level.width * 4),
                        rows_per_image: Some(level.height),
                    },
                    wgpu::Extent3d {
                        width: level.width,
                        height: level.height,
                        depth_or_array_layers: 1,
                    },
                );
            }
            views.push(texture.create_view(&Default::default()));
            let s = input.sampler;
            samplers.push(self.device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some(input.guid),
                address_mode_u: s.address_u,
                address_mode_v: s.address_v,
                address_mode_w: s.address_w,
                mag_filter: s.mag,
                min_filter: s.min,
                mipmap_filter: s.mip,
                lod_min_clamp: s.lod_min,
                lod_max_clamp: s.lod_max,
                anisotropy_clamp: s.anisotropy,
                ..Default::default()
            }));
        }
        let mut entries = Vec::new();
        for i in 0..3 {
            entries.push(wgpu::BindGroupEntry {
                binding: i as u32 * 2,
                resource: wgpu::BindingResource::TextureView(&views[i]),
            });
            entries.push(wgpu::BindGroupEntry {
                binding: i as u32 * 2 + 1,
                resource: wgpu::BindingResource::Sampler(&samplers[i]),
            });
        }
        let texture_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("resolved original world textures"),
            layout: &self.layouts[1],
            entries: &entries,
        });
        check_scopes(scopes).await?;
        Ok(NativeDraw {
            owner: Arc::clone(&self.owner),
            identity: batch.identity.clone(),
            source_mesh: batch.source_mesh,
            source_vertex_buffer: batch.vertex_buffer,
            source_index_buffer: batch.index_buffer,
            index_count: mesh.indices.len() as u32,
            primitive_ranges: mesh
                .draws
                .iter()
                .map(|d| (d.first_index, d.index_count))
                .collect(),
            vertices: vb,
            indices: ib,
            constants: uniform_buffers,
            groups: [uniform_group, texture_group],
            texture_guids: textures.map(|t| t.guid.to_owned()),
            vertex_upload_sha256: sha256(&packed),
        })
    }

    pub fn update_constants(
        &self,
        draw: &NativeDraw,
        constants: &Constants,
        alpha_test: Option<u8>,
    ) -> Result<()> {
        self.check_owner(draw)?;
        constants.validate()?;
        for (buffer, bytes) in draw.constants.iter().zip([
            words(&constants.vertex),
            words(&constants.pixel),
            alpha_bytes(alpha_test),
        ]) {
            self.queue.write_buffer(buffer, 0, &bytes);
        }
        Ok(())
    }
    fn check_owner(&self, draw: &NativeDraw) -> Result<()> {
        if !Arc::ptr_eq(&self.owner, &draw.owner) {
            return Err("draw resources belong to a different native program/device".into());
        }
        Ok(())
    }
    /// All validation precedes command emission. Original order and duplicate
    /// ranges are preserved. This function never submits or presents implicitly.
    pub fn encode(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        draw: &NativeDraw,
        batch: &OwnedDrawBatch,
    ) -> Result<()> {
        self.check_owner(draw)?;
        if draw.identity != batch.identity
            || draw.source_mesh != batch.source_mesh
            || draw.source_vertex_buffer != batch.vertex_buffer
            || draw.source_index_buffer != batch.index_buffer
        {
            return Err("draw batch differs from registered original mesh/buffers".into());
        }
        validate_ranges(batch, draw.index_count, &draw.primitive_ranges)?;
        pass.set_pipeline(&self.pipeline);
        pass.set_stencil_reference(self.stencil_reference);
        pass.set_blend_constant(self.blend_constant);
        pass.set_bind_group(0, &draw.groups[0], &[]);
        pass.set_bind_group(1, &draw.groups[1], &[]);
        pass.set_vertex_buffer(0, draw.vertices.slice(..));
        pass.set_index_buffer(draw.indices.slice(..), wgpu::IndexFormat::Uint16);
        for d in &batch.draws {
            pass.draw_indexed(d.first_index..d.first_index + d.index_count, 0, 0..1);
        }
        Ok(())
    }
}
fn alpha_bytes(alpha: Option<u8>) -> Vec<u8> {
    words(&[
        (f32::from(alpha.unwrap_or(0)) / 255.0).to_bits(),
        if alpha.is_some() { 1.0f32.to_bits() } else { 0 },
        0,
        0,
    ])
}
fn validate_ranges(batch: &OwnedDrawBatch, count: u32, primitives: &[(u32, u32)]) -> Result<()> {
    if batch.draws.is_empty()
        || batch.draws.len() > 65_536
        || batch.draws.iter().any(|d| {
            d.index_count == 0
                || d.index_count % 3 != 0
                || d.first_index
                    .checked_add(d.index_count)
                    .is_none_or(|end| end > count)
                || primitives.get(d.source_primitive as usize)
                    != Some(&(d.first_index, d.index_count))
        })
    {
        return Err("invalid world program triangle ranges".into());
    }
    Ok(())
}
fn validate_mesh(mesh: &OwnedMesh, batch: &OwnedDrawBatch, vertices: &[Vertex]) -> Result<()> {
    if vertices.is_empty()
        || vertices.len() != mesh.positions.len()
        || vertices.len() > MAX_DECODED / 28
        || mesh.vertex_stride < 12
        || mesh.vertex_bytes.len() > MAX_DECODED
        || vertices.len().checked_mul(mesh.vertex_stride) != Some(mesh.vertex_bytes.len())
        || mesh.indices.len() > MAX_DECODED / 2
        || mesh
            .indices
            .iter()
            .any(|i| usize::from(*i) >= vertices.len())
        || mesh.dictionary_index != batch.identity.dictionary_index
        || mesh.vertex_sha256 != batch.identity.vertex_sha256
        || mesh.index_sha256 != batch.identity.index_sha256
        || sha256(&mesh.vertex_bytes) != mesh.vertex_sha256
        || sha256(
            &mesh
                .indices
                .iter()
                .flat_map(|v| v.to_be_bytes())
                .collect::<Vec<_>>(),
        ) != mesh.index_sha256
    {
        return Err("world program mesh extent or identity mismatch".into());
    }
    let mut positions = mesh
        .declaration
        .iter()
        .filter(|d| d.usage == 0 && d.usage_index == 0);
    let declaration = positions
        .next()
        .ok_or("missing original position declaration")?;
    if positions.next().is_some()
        || declaration.stream != 0
        || declaration.format != 0x002a23b9
        || usize::from(declaration.offset) + 12 > mesh.vertex_stride
    {
        return Err("unsupported original position declaration".into());
    }
    for ((vertex, position), source) in vertices
        .iter()
        .zip(&mesh.positions)
        .zip(mesh.vertex_bytes.chunks_exact(mesh.vertex_stride))
    {
        if vertex.iter().any(|v| !v.is_finite())
            || !vertex[..3]
                .iter()
                .zip(position)
                .all(|(a, b)| a.to_bits() == b.to_bits())
            || vertex[..3].iter().enumerate().any(|(i, v)| {
                let offset = usize::from(declaration.offset) + i * 4;
                v.to_bits() != u32::from_be_bytes(source[offset..offset + 4].try_into().unwrap())
            })
        {
            return Err("decoded vertex position mismatch or nonfinite attribute".into());
        }
    }
    let primitives: Vec<_> = mesh
        .draws
        .iter()
        .map(|d| (d.first_index, d.index_count))
        .collect();
    validate_ranges(batch, mesh.indices.len() as u32, &primitives)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn explicit_pipeline_example() -> NativePipelineState {
        // Typed API example only. No original state observation or GPU action.
        NativePipelineState {
            color: wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba8Unorm,
                blend: Some(wgpu::BlendState {
                    color: wgpu::BlendComponent {
                        src_factor: wgpu::BlendFactor::Constant,
                        dst_factor: wgpu::BlendFactor::OneMinusConstant,
                        operation: wgpu::BlendOperation::ReverseSubtract,
                    },
                    alpha: wgpu::BlendComponent::REPLACE,
                }),
                write_mask: wgpu::ColorWrites::RED | wgpu::ColorWrites::ALPHA,
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Cw,
                cull_mode: Some(wgpu::Face::Front),
                unclipped_depth: false,
                polygon_mode: wgpu::PolygonMode::Fill,
                conservative: false,
            },
            depth_stencil: wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32FloatStencil8,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState {
                    front: wgpu::StencilFaceState {
                        compare: wgpu::CompareFunction::GreaterEqual,
                        fail_op: wgpu::StencilOperation::Replace,
                        depth_fail_op: wgpu::StencilOperation::IncrementWrap,
                        pass_op: wgpu::StencilOperation::Invert,
                    },
                    back: wgpu::StencilFaceState::IGNORE,
                    read_mask: 0x6d,
                    write_mask: 0x97,
                },
                bias: wgpu::DepthBiasState {
                    constant: -3,
                    slope_scale: 1.5,
                    clamp: 0.25,
                },
            },
            multisample: wgpu::MultisampleState {
                count: 1,
                mask: 5,
                alpha_to_coverage_enabled: false,
            },
            stencil_reference: 0xa6,
            blend_constant: wgpu::Color {
                r: 0.125,
                g: 0.25,
                b: 0.5,
                a: 1.0,
            },
        }
    }
    #[test]
    fn native_pipeline_state_accepts_explicit_v4_attachment_profile() {
        assert!(explicit_pipeline_example().validate().is_ok());
    }
    #[test]
    fn native_pipeline_state_rejects_unresolved_attachment_and_dynamic_values() {
        for case in 0..9 {
            let mut state = explicit_pipeline_example();
            match case {
                0 => state.color.format = wgpu::TextureFormat::R32Uint,
                1 => state.depth_stencil.format = wgpu::TextureFormat::Rgba8Unorm,
                2 => state.primitive.topology = wgpu::PrimitiveTopology::TriangleStrip,
                3 => state.primitive.strip_index_format = Some(wgpu::IndexFormat::Uint16),
                4 => state.multisample.count = 4,
                5 => state.multisample.alpha_to_coverage_enabled = true,
                6 => state.stencil_reference = 256,
                7 => state.depth_stencil.bias.slope_scale = f32::NAN,
                _ => state.blend_constant.a = f64::INFINITY,
            }
            assert!(state.validate().is_err());
        }
    }
    #[test]
    fn constants_preserve_bits_and_reject_bad_inputs() {
        let v: Vec<u8> = (0..32)
            .flat_map(|i| ((i as f32) - 13.0).to_be_bytes())
            .collect();
        let p = vec![0; 80];
        let c = Constants::from_big_endian(&v, &p).unwrap();
        assert_eq!(c.vertex[0], (-13.0f32).to_bits());
        assert_eq!(c.vertex[31], 18.0f32.to_bits());
        assert!(Constants::from_big_endian(&v[..127], &p).is_err());
        let mut bad = v;
        bad[..4].copy_from_slice(&f32::NAN.to_be_bytes());
        assert!(Constants::from_big_endian(&bad, &p).is_err());
        assert_eq!(alpha_bytes(Some(30))[..4], (30.0f32 / 255.0).to_le_bytes());
        assert_eq!(&alpha_bytes(None)[4..8], &[0; 4]);
    }
    #[test]
    fn missing_mips_and_incompatible_sampler_are_rejected() {
        let rgba = vec![255; 16];
        let digest = sha256(&rgba);
        let levels = [TextureLevel {
            width: 2,
            height: 2,
            rgba: &rgba,
            rgba_sha256: &digest,
        }];
        let sampler = SamplerState {
            address_u: wgpu::AddressMode::ClampToEdge,
            address_v: wgpu::AddressMode::ClampToEdge,
            address_w: wgpu::AddressMode::ClampToEdge,
            min: wgpu::FilterMode::Linear,
            mag: wgpu::FilterMode::Linear,
            mip: wgpu::MipmapFilterMode::Linear,
            anisotropy: 4,
            lod_min: 0.0,
            lod_max: 0.0,
        };
        let mut input = TextureInput {
            guid: "0123456789abcdef",
            levels: &levels,
            format: wgpu::TextureFormat::Rgba8Unorm,
            sampler,
        };
        assert!(input.validate().is_ok());
        input.sampler.lod_max = 1.0;
        assert!(input.validate().is_err());
        input.sampler.lod_max = 0.0;
        input.sampler.min = wgpu::FilterMode::Nearest;
        assert!(input.validate().is_err());
        input.sampler = sampler;
        input.guid = "missing";
        assert!(input.validate().is_err());
        input.guid = "0123456789abcdef";
        input.format = wgpu::TextureFormat::Rgba16Float;
        assert!(input.validate().is_err());
        input.format = wgpu::TextureFormat::Rgba8UnormSrgb;
        assert!(input.validate().is_ok());
        let malformed = [
            TextureLevel {
                width: 2,
                height: 2,
                rgba: &rgba,
                rgba_sha256: &digest,
            },
            TextureLevel {
                width: u32::MAX,
                height: u32::MAX,
                rgba: &[],
                rgba_sha256: "",
            },
        ];
        input.levels = &malformed;
        assert!(input.validate().is_err());
    }
    #[test]
    fn selections_preserve_order_but_reject_changed_primitive_or_overflow() {
        use crate::world_submission::{MeshIdentity, SelectedDraw, Selection};
        let mut batch = OwnedDrawBatch {
            source_batch: 4,
            source_mesh: 8,
            index_buffer: 12,
            vertex_buffer: 16,
            identity: MeshIdentity {
                arena_id: String::new(),
                arena_sha256: String::new(),
                dictionary_index: 0,
                vertex_sha256: String::new(),
                index_sha256: String::new(),
            },
            selection: Selection::Primary,
            draws: vec![
                SelectedDraw {
                    source_primitive: 1,
                    first_index: 3,
                    index_count: 6,
                },
                SelectedDraw {
                    source_primitive: 0,
                    first_index: 0,
                    index_count: 3,
                },
                SelectedDraw {
                    source_primitive: 1,
                    first_index: 3,
                    index_count: 6,
                },
            ],
        };
        let primitives = [(0, 3), (3, 6)];
        assert!(validate_ranges(&batch, 9, &primitives).is_ok());
        assert_eq!(
            batch
                .draws
                .iter()
                .map(|d| d.source_primitive)
                .collect::<Vec<_>>(),
            [1, 0, 1]
        );
        batch.draws[0].first_index = 0;
        assert!(validate_ranges(&batch, 9, &primitives).is_err());
        batch.draws[0].first_index = u32::MAX;
        assert!(validate_ranges(&batch, u32::MAX, &[(0, 3), (u32::MAX, 6)]).is_err());
        batch.draws[0].first_index = 3;
        batch.draws[0].source_primitive = 2;
        assert!(validate_ranges(&batch, 9, &primitives).is_err());
    }
    #[test]
    fn mesh_validation_rejects_detached_positions_and_changed_sources() {
        use crate::world_mesh::{DrawRange, MaterialRecord, ResourceReference, VertexElement};
        use crate::world_submission::{MeshIdentity, SelectedDraw, Selection};
        let positions = vec![[0.0f32, 0., 0.], [1., 0., 0.], [0., 1., 0.]];
        let raw: Vec<_> = positions
            .iter()
            .flatten()
            .flat_map(|v| v.to_be_bytes())
            .collect();
        let indices = vec![0u16, 1, 2];
        let vertex_sha256 = sha256(&raw);
        let index_sha256 = sha256(
            &indices
                .iter()
                .flat_map(|i| i.to_be_bytes())
                .collect::<Vec<_>>(),
        );
        let reference = ResourceReference {
            dictionary_index: 0,
            byte_offset: 0,
        };
        let mut mesh = OwnedMesh {
            dictionary_index: 0,
            bounds: [[0.; 3], [1.; 3]],
            vertex_stride: 12,
            declaration: vec![VertexElement {
                stream: 0,
                offset: 0,
                format: 0x002a23b9,
                usage: 0,
                usage_index: 0,
            }],
            vertex_resource: reference.clone(),
            index_resource: reference.clone(),
            bindings_resource: reference.clone(),
            auxiliary_references: vec![],
            vertex_bytes: raw,
            vertex_sha256: vertex_sha256.clone(),
            index_sha256: index_sha256.clone(),
            positions,
            indices,
            draws: vec![DrawRange {
                first_index: 0,
                index_count: 3,
            }],
            material: MaterialRecord {
                reference,
                row: 0,
                properties: vec![],
            },
        };
        let batch = OwnedDrawBatch {
            source_batch: 4,
            source_mesh: 8,
            index_buffer: 12,
            vertex_buffer: 16,
            identity: MeshIdentity {
                arena_id: String::new(),
                arena_sha256: String::new(),
                dictionary_index: 0,
                vertex_sha256,
                index_sha256,
            },
            selection: Selection::All,
            draws: vec![SelectedDraw {
                source_primitive: 0,
                first_index: 0,
                index_count: 3,
            }],
        };
        let mut vertices: Vec<Vertex> = mesh
            .positions
            .iter()
            .map(|p| [p[0], p[1], p[2], 0., 0., 0., 0.])
            .collect();
        assert!(validate_mesh(&mesh, &batch, &vertices).is_ok());
        mesh.positions[0][0] = 0.5;
        vertices[0][0] = 0.5;
        assert!(validate_mesh(&mesh, &batch, &vertices).is_err());
        mesh.positions[0][0] = 0.;
        vertices[0][0] = 0.;
        vertices[1][3] = f32::NAN;
        assert!(validate_mesh(&mesh, &batch, &vertices).is_err());
        vertices[1][3] = 0.;
        mesh.vertex_bytes[0] = 1;
        assert!(validate_mesh(&mesh, &batch, &vertices).is_err());
        mesh.vertex_bytes[0] = 0;
        mesh.indices[0] = 3;
        assert!(validate_mesh(&mesh, &batch, &vertices).is_err());
        mesh.indices[0] = 0;
        mesh.declaration[0].format = 0;
        assert!(validate_mesh(&mesh, &batch, &vertices).is_err());
    }
}
