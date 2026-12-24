//! Draws the points and links with WebGPU, or WebGL2 where WebGPU doesn't work.

use bytemuck::{Pod, Zeroable};
use glam::Mat4;
use wgpu::util::DeviceExt;

use crate::graph::{Graph, Point};

/// Where the light of points and links adds up, before it's compressed for the screen.
const LIGHT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Frame {
    camera: Mat4,
    screen: [f32; 2],
    point_size: f32,
    link_light: f32,
}

pub struct Renderer {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    max_size: u32,
    device: wgpu::Device,
    queue: wgpu::Queue,
    frame: wgpu::Buffer,
    frame_binding: wgpu::BindGroup,
    light_layout: wgpu::BindGroupLayout,
    light: Light,
    links_pipeline: wgpu::RenderPipeline,
    points_pipeline: wgpu::RenderPipeline,
    screen_pipeline: wgpu::RenderPipeline,
    points: wgpu::Buffer,
    point_count: u32,
    links: wgpu::Buffer,
    link_count: u32,
    /// How many links are in the picture so far.
    links_drawn: u32,
    camera: Mat4,
    /// What draws, for the page: the browser's API and the graphics card.
    pub description: String,
}

impl Renderer {
    pub async fn new(canvas: web_sys::HtmlCanvasElement, graph: &Graph) -> Result<Self, String> {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu::Backends::BROWSER_WEBGPU | wgpu::Backends::GL;
        let instance = wgpu::util::new_instance_with_webgpu_detection(descriptor).await;

        let (width, height) = (canvas.width(), canvas.height());
        let surface = instance
            .create_surface(wgpu::SurfaceTarget::Canvas(canvas))
            .map_err(|error| format!("Neither WebGPU nor WebGL2 works here: {error}"))?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                ..Default::default()
            })
            .await
            .map_err(|error| format!("No graphics card found: {error}"))?;
        let limits = wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits());
        let max_size = limits.max_texture_dimension_2d;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                required_limits: limits,
                ..Default::default()
            })
            .await
            .map_err(|error| format!("The graphics card refused to start: {error}"))?;

        let info = adapter.get_info();
        let api = match info.backend {
            wgpu::Backend::BrowserWebGpu => "WebGPU",
            _ => "WebGL2 (no WebGPU here)",
        };
        let card = if info.name.is_empty() {
            "card not named by the browser"
        } else {
            &info.name
        };
        let description = format!("{api}, {card}");

        let config = surface
            .get_default_config(
                &adapter,
                width.clamp(1, max_size),
                height.clamp(1, max_size),
            )
            .ok_or("The graphics card can't draw on this page")?;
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

        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&frame_layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::include_wgsl!("shader.wgsl"));
        let pipeline = |name: &str, vertex: &str, fragment: &str, topology, step_mode| {
            let add = wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::One,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            };
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(name),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vertex),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: size_of::<Point>() as u64,
                        step_mode,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Unorm8x4],
                    })],
                },
                primitive: wgpu::PrimitiveState {
                    topology,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: LIGHT,
                        blend: Some(wgpu::BlendState {
                            color: add,
                            alpha: add,
                        }),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let links_pipeline = pipeline(
            "links",
            "link_vertex",
            "link_fragment",
            wgpu::PrimitiveTopology::LineList,
            wgpu::VertexStepMode::Vertex,
        );
        let points_pipeline = pipeline(
            "points",
            "point_vertex",
            "point_fragment",
            wgpu::PrimitiveTopology::TriangleStrip,
            wgpu::VertexStepMode::Instance,
        );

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
        let light = Light::new(&device, &light_layout, &config);
        let screen_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("screen"),
            bind_group_layouts: &[Some(&frame_layout), Some(&light_layout)],
            immediate_size: 0,
        });
        let screen_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("screen"),
            layout: Some(&screen_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("screen_vertex"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("screen_fragment"),
                compilation_options: Default::default(),
                targets: &[Some(config.format.into())],
            }),
            multiview_mask: None,
            cache: None,
        });

        let points = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("points"),
            contents: bytemuck::cast_slice(&graph.points),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let links = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("links"),
            contents: bytemuck::cast_slice(&graph.links),
            usage: wgpu::BufferUsages::INDEX,
        });

        Ok(Self {
            surface,
            config,
            max_size,
            device,
            queue,
            frame,
            frame_binding,
            light_layout,
            light,
            links_pipeline,
            points_pipeline,
            screen_pipeline,
            points,
            point_count: graph.points.len() as u32,
            links,
            link_count: graph.links.len() as u32,
            links_drawn: 0,
            camera: Mat4::IDENTITY,
            description,
        })
    }

    /// True when the size changed: the picture is then lost, and `draw` must start a new one.
    pub fn resize(&mut self, width: u32, height: u32) -> bool {
        let (width, height) = (
            width.clamp(1, self.max_size),
            height.clamp(1, self.max_size),
        );
        let changed = (width, height) != (self.config.width, self.config.height);
        if changed {
            (self.config.width, self.config.height) = (width, height);
            self.surface.configure(&self.device, &self.config);
            self.light = Light::new(&self.device, &self.light_layout, &self.config);
        }
        changed
    }

    pub fn size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    /// The part of the links that is in the picture, in 0..=1.
    pub fn progress(&self) -> f32 {
        self.links_drawn as f32 / self.link_count as f32
    }

    /// Draws a share of the links. With a new camera it starts a new picture, without one it adds
    /// the next links to the picture.
    pub fn draw(&mut self, new_camera: Option<Mat4>, share: f32) {
        use wgpu::CurrentSurfaceTexture::{Lost, Outdated, Suboptimal, Success};
        if let Some(camera) = new_camera {
            self.camera = camera;
            self.links_drawn = 0;
        }
        let target = match self.surface.get_current_texture() {
            Success(target) | Suboptimal(target) => target,
            Outdated | Lost => return self.surface.configure(&self.device, &self.config),
            _ => return,
        };
        // Nothing drawn yet: also the case after a frame that failed above.
        let start = self.links_drawn == 0;
        let first = self.links_drawn;
        let count = ((self.link_count as f32 * share) as u32).max(1);
        self.links_drawn = (first + count).min(self.link_count);

        let (width, height) = (self.config.width as f32, self.config.height as f32);
        let frame = Frame {
            camera: self.camera,
            screen: [width, height],
            point_size: height * 0.004,
            link_light: 1.0 / self.progress(),
        };
        self.queue
            .write_buffer(&self.frame, 0, bytemuck::bytes_of(&frame));

        let view = target.texture.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = begin_pass(&mut encoder, &self.light.links, start);
            pass.set_bind_group(0, &self.frame_binding, &[]);
            pass.set_vertex_buffer(0, self.points.slice(..));
            pass.set_pipeline(&self.links_pipeline);
            pass.set_index_buffer(self.links.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(first * 2..self.links_drawn * 2, 0, 0..1);
        }
        if start {
            let mut pass = begin_pass(&mut encoder, &self.light.points, true);
            pass.set_bind_group(0, &self.frame_binding, &[]);
            pass.set_vertex_buffer(0, self.points.slice(..));
            pass.set_pipeline(&self.points_pipeline);
            pass.draw(0..4, 0..self.point_count);
        }
        {
            let mut pass = begin_pass(&mut encoder, &view, true);
            pass.set_bind_group(0, &self.frame_binding, &[]);
            pass.set_bind_group(1, &self.light.binding, &[]);
            pass.set_pipeline(&self.screen_pipeline);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit([encoder.finish()]);
        self.queue.present(target);
    }
}

/// The light of the links and of the points, apart: links are added over several frames, and
/// only their light is scaled to make up for the missing ones.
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
    clear: bool,
) -> wgpu::RenderPass<'a> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load: if clear {
                    wgpu::LoadOp::Clear(wgpu::Color::BLACK)
                } else {
                    wgpu::LoadOp::Load
                },
                store: wgpu::StoreOp::Store,
            },
        })],
        ..Default::default()
    })
}
