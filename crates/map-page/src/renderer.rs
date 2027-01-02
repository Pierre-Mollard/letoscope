//! Draws the scene with WebGPU, or with WebGL2 where it is missing. It knows nothing about code.

use bytemuck::{Pod, Zeroable};
use glam::Mat4;
use wgpu::util::DeviceExt;

use crate::scene::{Line, Lit, Point, Scene};

/// Where the light of the points and of the links is added, before it goes on the screen.
const LIGHT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// The smallest light that can be added many times: a smaller one is lost in the precision of [`LIGHT`].
const SMALLEST_LIGHT: f32 = 0.0075;

/// The light that is left to what is not lit.
const DIM: f32 = 0.06;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Frame {
    camera: Mat4,
    screen: [f32; 2],
    point_size: f32,
    link_light: f32,
    accent: [f32; 3],
    dim: f32,
    link_strength: f32,
    smallest: f32,
    _room: [f32; 2],
}

/// From where the scene is seen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub camera: Mat4,
    /// The radius of a point at a distance of 1, in pixels.
    pub point_size: f32,
    /// The real pixels in one of the page.
    pub density: f32,
}

struct Buffers {
    points: wgpu::Buffer,
    point_count: u32,
    lines: wgpu::Buffer,
    line_count: u32,
}

struct Pipelines {
    links: wgpu::RenderPipeline,
    points: wgpu::RenderPipeline,
    lit_links: wgpu::RenderPipeline,
    lit_points: wgpu::RenderPipeline,
    screen: wgpu::RenderPipeline,
    floor: wgpu::RenderPipeline,
}

pub struct Renderer {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    largest: u32,
    device: wgpu::Device,
    queue: wgpu::Queue,
    frame: wgpu::Buffer,
    frame_binding: wgpu::BindGroup,
    light_layout: wgpu::BindGroupLayout,
    light: Light,
    pipelines: Pipelines,
    scene: Buffers,
    lit: Option<Buffers>,
    accent: [f32; 3],
    /// How many lines are in the picture.
    drawn: u32,
    view: View,
}

impl Renderer {
    pub async fn new(
        canvas: web_sys::HtmlCanvasElement,
        scene: &Scene,
        accent: [u8; 3],
    ) -> Result<Self, String> {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu::Backends::BROWSER_WEBGPU | wgpu::Backends::GL;
        let instance = wgpu::util::new_instance_with_webgpu_detection(descriptor).await;
        let (width, height) = (canvas.width(), canvas.height());
        let surface = instance
            .create_surface(wgpu::SurfaceTarget::Canvas(canvas))
            .map_err(|error| format!("Neither WebGPU nor WebGL2 works in this browser: {error}"))?;
        let options = wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            ..Default::default()
        };
        let adapter = instance.request_adapter(&options).await;
        let adapter = adapter.map_err(|error| format!("No graphics card was found: {error}"))?;
        let mut limits =
            wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits());
        // The links of a huge project are in one buffer.
        limits.max_buffer_size = adapter.limits().max_buffer_size;
        let largest = limits.max_texture_dimension_2d;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                required_limits: limits,
                ..Default::default()
            })
            .await
            .map_err(|error| format!("The graphics card refuses to start: {error}"))?;
        let config = surface
            .get_default_config(&adapter, width.clamp(1, largest), height.clamp(1, largest))
            .ok_or("The graphics card can't draw in this page")?;
        surface.configure(&device, &config);

        let frame = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame"),
            size: size_of::<Frame>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frame"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let frame_binding = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frame"),
            layout: &frame_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: frame.as_entire_binding(),
            }],
        });
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let light_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("light"),
            entries: &[texture(0), texture(1)],
        });
        Ok(Self {
            light: Light::new(&device, &light_layout, &config),
            pipelines: Pipelines::new(&device, &frame_layout, &light_layout, config.format),
            scene: Buffers::new(
                &device,
                &scene.points,
                bytemuck::cast_slice::<Line, u8>(&scene.lines),
                scene.lines.len(),
                wgpu::BufferUsages::INDEX,
            ),
            lit: None,
            accent: accent.map(|one| f32::from(one) / 255.0),
            surface,
            config,
            largest,
            device,
            queue,
            frame,
            frame_binding,
            light_layout,
            drawn: 0,
            view: View {
                camera: Mat4::IDENTITY,
                point_size: 1.0,
                density: 1.0,
            },
        })
    }

    /// Shows something in front of the rest. The next picture has to be a new one.
    pub fn light(&mut self, lit: Option<&Lit>) {
        self.lit = lit.map(|lit| {
            Buffers::new(
                &self.device,
                &lit.points,
                bytemuck::cast_slice(&lit.lines),
                lit.lines.len(),
                wgpu::BufferUsages::VERTEX,
            )
        });
    }

    /// `true` when the size has changed: the picture is then lost.
    pub fn resize(&mut self, width: u32, height: u32) -> bool {
        let (width, height) = (width.clamp(1, self.largest), height.clamp(1, self.largest));
        let has_changed = (width, height) != (self.config.width, self.config.height);
        if has_changed {
            (self.config.width, self.config.height) = (width, height);
            self.surface.configure(&self.device, &self.config);
            self.light = Light::new(&self.device, &self.light_layout, &self.config);
        }
        has_changed
    }

    pub fn is_complete(&self) -> bool {
        self.drawn >= self.scene.line_count.max(1)
    }

    /// Draws a share of the links. With a view, it is a new picture. Without one, the next links are added to it.
    pub fn draw(&mut self, view: Option<View>, share: f32) {
        use wgpu::CurrentSurfaceTexture::{Lost, Outdated, Suboptimal, Success};
        if let Some(view) = view {
            self.view = view;
            self.drawn = 0;
        }
        let target = match self.surface.get_current_texture() {
            Success(target) | Suboptimal(target) => target,
            Outdated | Lost => return self.surface.configure(&self.device, &self.config),
            _ => return,
        };
        // Also after a picture that could not be drawn.
        let is_new = self.drawn == 0;
        let all = self.scene.line_count;
        let first = self.drawn;
        let last = first.saturating_add(((all as f32 * share) as u32).max(1));
        // Without any link, the picture is complete too.
        self.drawn = last.min(all.max(1));
        let lines = first * 2..self.drawn.min(all) * 2;
        // With more links, each one has less light: a huge project would be all white.
        let wanted = (900.0 / all.max(1) as f32).clamp(0.0004, 0.2);
        let strength = wanted.max(SMALLEST_LIGHT);
        let frame = Frame {
            camera: self.view.camera,
            screen: [self.config.width as f32, self.config.height as f32],
            point_size: self.view.point_size * self.view.density,
            link_light: all.max(1) as f32 / self.drawn as f32 * wanted / strength,
            accent: self.accent,
            dim: if self.lit.is_some() { DIM } else { 1.0 },
            link_strength: strength,
            smallest: 1.2 * self.view.density,
            _room: [0.0; 2],
        };
        self.queue
            .write_buffer(&self.frame, 0, bytemuck::bytes_of(&frame));

        let view = target.texture.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = begin_pass(&mut encoder, &self.light.links, is_new);
            pass.set_bind_group(0, &self.frame_binding, &[]);
            pass.set_vertex_buffer(0, self.scene.points.slice(..));
            pass.set_pipeline(&self.pipelines.links);
            pass.set_index_buffer(self.scene.lines.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(lines, 0, 0..1);
        }
        if is_new {
            let mut pass = begin_pass(&mut encoder, &self.light.points, true);
            pass.set_bind_group(0, &self.frame_binding, &[]);
            pass.set_pipeline(&self.pipelines.points);
            pass.set_vertex_buffer(0, self.scene.points.slice(..));
            pass.draw(0..4, 0..self.scene.point_count);
            if let Some(lit) = &self.lit {
                pass.set_pipeline(&self.pipelines.lit_links);
                pass.set_vertex_buffer(0, lit.lines.slice(..));
                pass.draw(0..lit.line_count, 0..1);
                pass.set_pipeline(&self.pipelines.lit_points);
                pass.set_vertex_buffer(0, lit.points.slice(..));
                pass.draw(0..4, 0..lit.point_count);
            }
        }
        {
            let mut pass = begin_pass(&mut encoder, &view, true);
            pass.set_bind_group(0, &self.frame_binding, &[]);
            pass.set_bind_group(1, &self.light.binding, &[]);
            pass.set_pipeline(&self.pipelines.screen);
            pass.draw(0..3, 0..1);
            pass.set_pipeline(&self.pipelines.floor);
            pass.draw(0..4, 0..1);
        }
        self.queue.submit([encoder.finish()]);
        self.queue.present(target);
    }
}

impl Buffers {
    fn new(
        device: &wgpu::Device,
        points: &[Point],
        lines: &[u8],
        line_count: usize,
        usage: wgpu::BufferUsages,
    ) -> Self {
        let buffer = |contents: &[u8], usage| {
            // An empty buffer can't be used.
            let contents = if contents.is_empty() {
                &[0; 16]
            } else {
                contents
            };
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents,
                usage,
            })
        };
        Self {
            points: buffer(bytemuck::cast_slice(points), wgpu::BufferUsages::VERTEX),
            point_count: points.len() as u32,
            lines: buffer(lines, usage),
            line_count: line_count as u32,
        }
    }
}

/// What a pipeline reads, and how.
struct Shape {
    vertex: &'static str,
    fragment: &'static str,
    topology: wgpu::PrimitiveTopology,
    /// `None` when it has no buffer.
    step: Option<wgpu::VertexStepMode>,
    format: wgpu::TextureFormat,
    /// What is left of its light, when it is added to what is there. `None` when it replaces it.
    added: Option<wgpu::BlendFactor>,
}

impl Pipelines {
    fn new(
        device: &wgpu::Device,
        frame: &wgpu::BindGroupLayout,
        light: &wgpu::BindGroupLayout,
        screen: wgpu::TextureFormat,
    ) -> Self {
        use wgpu::PrimitiveTopology::{LineList, TriangleList, TriangleStrip};
        use wgpu::VertexStepMode::{Instance, Vertex};
        let layout = |groups: &[Option<&wgpu::BindGroupLayout>]| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: None,
                bind_group_layouts: groups,
                immediate_size: 0,
            })
        };
        let (alone, with_light) = (layout(&[Some(frame)]), layout(&[Some(frame), Some(light)]));
        let shader = device.create_shader_module(wgpu::include_wgsl!("shader.wgsl"));
        let pipeline = |layout: &wgpu::PipelineLayout, shape: Shape| {
            let blend = shape.added.map(|src_factor| {
                let add = wgpu::BlendComponent {
                    src_factor,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                };
                wgpu::BlendState {
                    color: add,
                    alpha: add,
                }
            });
            let attributes = wgpu::vertex_attr_array![0 => Float32x3, 1 => Unorm8x4];
            let buffer = shape.step.map(|step_mode| {
                Some(wgpu::VertexBufferLayout {
                    array_stride: size_of::<Point>() as u64,
                    step_mode,
                    attributes: &attributes,
                })
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(shape.vertex),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(shape.vertex),
                    compilation_options: Default::default(),
                    buffers: buffer.as_slice(),
                },
                primitive: wgpu::PrimitiveState {
                    topology: shape.topology,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(shape.fragment),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: shape.format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let light = |vertex, fragment, topology, step| {
            let shape = Shape {
                vertex,
                fragment,
                topology,
                step: Some(step),
                format: LIGHT,
                added: Some(wgpu::BlendFactor::One),
            };
            pipeline(&alone, shape)
        };
        Self {
            links: light("link_vertex", "link_fragment", LineList, Vertex),
            points: light("point_vertex", "point_fragment", TriangleStrip, Instance),
            lit_links: light("lit_link_vertex", "link_fragment", LineList, Vertex),
            lit_points: light(
                "lit_point_vertex",
                "point_fragment",
                TriangleStrip,
                Instance,
            ),
            screen: pipeline(
                &with_light,
                Shape {
                    vertex: "screen_vertex",
                    fragment: "screen_fragment",
                    topology: TriangleList,
                    step: None,
                    format: screen,
                    added: None,
                },
            ),
            floor: pipeline(
                &alone,
                Shape {
                    vertex: "floor_vertex",
                    fragment: "floor_fragment",
                    topology: TriangleStrip,
                    step: None,
                    format: screen,
                    // It is behind: what shines hides it.
                    added: Some(wgpu::BlendFactor::OneMinusDst),
                },
            ),
        }
    }
}

/// The light of the links and the one of the points are apart: the links come over several pictures, and only their light makes up for those
/// that are missing.
struct Light {
    links: wgpu::TextureView,
    points: wgpu::TextureView,
    binding: wgpu::BindGroup,
}

impl Light {
    fn new(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        config: &wgpu::SurfaceConfiguration,
    ) -> Self {
        let texture = |label| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: config.width,
                    height: config.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: LIGHT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
                texture_binding_view_dimension: None,
            });
            texture.create_view(&Default::default())
        };
        let (links, points) = (texture("links"), texture("points"));
        let entry = |binding, view| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        };
        let binding = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("light"),
            layout,
            entries: &[entry(0, &links), entry(1, &points)],
        });
        Self {
            links,
            points,
            binding,
        }
    }
}

fn begin_pass<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    is_new: bool,
) -> wgpu::RenderPass<'a> {
    let load = match is_new {
        true => wgpu::LoadOp::Clear(wgpu::Color::BLACK),
        false => wgpu::LoadOp::Load,
    };
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    })
}
