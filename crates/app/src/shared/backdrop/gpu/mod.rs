//! A theme's sky, picture, the picture's effects and its `layers` drawn on
//! the GPU, for what lies under the scene.
//!
//! GPUI takes no shaders of ours, so this has a device of its own (`wgpu`:
//! Metal, Direct3D 12, Vulkan or GL), on the power-saving GPU, shared by
//! every window and made only while a theme that needs it shows. It runs on
//! its own thread ([`super::runner`]) and draws straight to the screen
//! where it can ([`crate::platform::underlay`]); elsewhere the window
//! paints a finished picture.
//!
//! What keeps it light: at most [`MAX_PIXELS`] are drawn whatever the
//! window's size, fewer when the GPU is slow ([`Stage::settle`]); targets
//! and pipelines are made once; what doesn't change isn't uploaded again;
//! and particles are placed by the vertex shader from their number and the
//! time, so the CPU does nothing per particle.

mod wgsl;

pub use wgsl::MAX_CODE as MAX_SHADER;

use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use gentle_core::backdrop_layers::{
    self, Blend, Kind, MAX_COLORS, Post, ShaderSource, declared, detail, still,
};
use gpui_kit::RenderImage;
use wgpu::util::DeviceExt as _;

use super::effects::{Effects, Map, Picture};
use super::model::{Art, Effect, EffectKind, LayerSource, MAX_EFFECTS};
use super::scene::AppState;
use crate::platform::underlay::Layer;
use wgsl::channels;

/// The shaders a theme can name in a `shader` layer.
pub const SHADERS: &[(&str, &str)] = &[
    (
        "aurora",
        include_str!("../../../../themes/shaders/aurora.wgsl"),
    ),
    (
        "bokeh",
        include_str!("../../../../themes/shaders/bokeh.wgsl"),
    ),
    (
        "clouds",
        include_str!("../../../../themes/shaders/clouds.wgsl"),
    ),
    ("fog", include_str!("../../../../themes/shaders/fog.wgsl")),
    (
        "nebula",
        include_str!("../../../../themes/shaders/nebula.wgsl"),
    ),
    (
        "rain-glass",
        include_str!("../../../../themes/shaders/rain-glass.wgsl"),
    ),
    ("rays", include_str!("../../../../themes/shaders/rays.wgsl")),
    (
        "ridges",
        include_str!("../../../../themes/shaders/ridges.wgsl"),
    ),
    (
        "stars",
        include_str!("../../../../themes/shaders/stars.wgsl"),
    ),
    (
        "water",
        include_str!("../../../../themes/shaders/water.wgsl"),
    ),
];

/// A built-in shader's code by name.
pub fn builtin_shader(name: &str) -> Option<&'static str> {
    SHADERS.iter().find(|(n, _)| *n == name).map(|(_, c)| *c)
}

/// The built-in shaders and their params, for the guide agents read.
pub fn shader_reference() -> String {
    use gentle_core::backdrop_layers::{Fallback, Param};
    let mut text = String::new();
    for (name, code) in SHADERS {
        let about: Vec<&str> = code
            .lines()
            .take_while(|line| line.starts_with("//") && !line.contains("@param"))
            .map(|line| line.trim_start_matches('/').trim())
            .collect();
        text.push_str(&format!("- `{name}`: {}\n", about.join(" ")));
        for param in declared(code).unwrap_or_default() {
            let default = match param.fallback {
                Fallback::Value(Param::Number(n)) => n.to_string(),
                Fallback::Value(Param::Color(c)) => format!("#{c:06x}"),
                Fallback::Value(Param::Vector { values, len }) => format!("{:?}", &values[..len]),
                Fallback::Tone(tone) => format!("the theme's {tone}"),
            };
            text.push_str(&format!(
                "  - `{}` ({default}): {}\n",
                param.name, param.about
            ));
        }
    }
    text
}

/// The most pixels a frame draws: a 1440 × 1000 window's. The picture lies
/// behind glass; a larger window shows it scaled up.
pub const MAX_PIXELS: f32 = 1_440_000.;
/// How much of that each side keeps as the GPU falls behind.
const SCALES: [f32; 6] = [1., 0.85, 0.7, 0.55, 0.45, 0.35];
/// The most of the GPU's time frames may take before they are drawn smaller.
const GPU_SHARE: f64 = 0.25;
/// A frame this quick is never drawn smaller, however often it comes.
const QUICK: Duration = Duration::from_millis(4);
/// How long a frame may take before the layers are given up.
const TIMEOUT: Duration = Duration::from_secs(2);
/// How the error of one that takes longer starts.
const LATE: &str = "a frame took more than";
/// The size new layers are tried at before the window's, and how long one
/// may take there: a shader a thousand times too heavy is caught while a
/// frame of it is still harmless.
const TRIAL: (u32, u32) = (64, 40);
const TRIAL_LIMIT: Duration = Duration::from_millis(60);
/// How many times it is tried before it is left out: whatever else keeps the
/// GPU busy is no fault of its own.
const TRIES: usize = 4;
/// Pictures are kept no wider than this on the GPU.
const MAX_PICTURE: u32 = 2560;

/// Room past white, so bright light can bloom.
const LIGHT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const PIXELS: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// What the screen takes.
const SCREEN: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

/// What the uniforms hold, in floats.
const SCENE_FLOATS: usize = 12 + MAX_EFFECTS + 4;
const LAYER_FLOATS: usize = 12 + 16 * 4;
const POST_FLOATS: usize = 20;
/// Where the post's values start in the buffer that holds all that changes
/// from frame to frame, in floats: one write to the GPU per frame.
const POST_AT: usize = 64;

fn bytes(floats: &[f32]) -> Vec<u8> {
    floats.iter().flat_map(|f| f.to_ne_bytes()).collect()
}

/// The device every stage draws with.
struct Gpu {
    instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// The scene, sampler, layers so far and theme (group 0).
    scene_layout: wgpu::BindGroupLayout,
    /// A layer's values and picture (group 1).
    layer_layout: wgpu::BindGroupLayout,
    post_layout: wgpu::BindGroupLayout,
    layers: wgpu::PipelineLayout,
    sampler: wgpu::Sampler,
    /// The app's own layers (`layers.wgsl`).
    kit: wgpu::ShaderModule,
    bright: wgpu::RenderPipeline,
    spread: wgpu::RenderPipeline,
    finish_pixels: wgpu::RenderPipeline,
    finish_screen: wgpu::RenderPipeline,
    /// Bound where a layer has no picture, or nothing reads what is below.
    blank: wgpu::TextureView,
    /// The device went away (a driver update, a GPU unplugged).
    lost: Arc<AtomicBool>,
    /// The CPU writes straight into the GPU's memory.
    mappable: bool,
    /// The first error nothing else caught.
    error: Arc<Mutex<Option<String>>>,
}

static SHARED: Mutex<Weak<Gpu>> = Mutex::new(Weak::new());

/// `count` floats of `buffer` from `start`, as a binding.
fn part(buffer: &wgpu::Buffer, start: usize, count: usize) -> wgpu::BindingResource<'_> {
    wgpu::BindingResource::Buffer(wgpu::BufferBinding {
        buffer,
        offset: start as u64 * 4,
        size: std::num::NonZeroU64::new(count as u64 * 4),
    })
}

fn uniform_entry(binding: u32, stages: wgpu::ShaderStages) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: stages,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

fn blending(blend: Blend) -> wgpu::BlendState {
    use wgpu::{BlendComponent, BlendFactor as F, BlendOperation::Add};
    let mix = |src_factor, dst_factor| BlendComponent {
        src_factor,
        dst_factor,
        operation: Add,
    };
    let over = mix(F::One, F::OneMinusSrcAlpha);
    match blend {
        Blend::Normal => wgpu::BlendState {
            color: over,
            alpha: over,
        },
        Blend::Add => wgpu::BlendState {
            color: mix(F::One, F::One),
            alpha: over,
        },
        Blend::Screen => wgpu::BlendState {
            color: mix(F::One, F::OneMinusSrc),
            alpha: over,
        },
        Blend::Multiply => wgpu::BlendState {
            color: mix(F::Dst, F::Zero),
            alpha: mix(F::Zero, F::One),
        },
    }
}

/// A pipeline from one module's `vertex` to another's `fragment`.
struct Draws<'a> {
    layout: &'a wgpu::PipelineLayout,
    vertex: (&'a wgpu::ShaderModule, &'a str),
    fragment: (&'a wgpu::ShaderModule, &'a str),
    topology: wgpu::PrimitiveTopology,
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
}

fn pipeline(device: &wgpu::Device, draws: Draws) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(draws.fragment.1),
        layout: Some(draws.layout),
        vertex: wgpu::VertexState {
            module: draws.vertex.0,
            entry_point: Some(draws.vertex.1),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState {
            topology: draws.topology,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: draws.fragment.0,
            entry_point: Some(draws.fragment.1),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: draws.format,
                blend: draws.blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

/// How the GPU is opened. Left to choose its shader compiler, wgpu loads on
/// Windows the first `dxcompiler.dll` in the PATH, whoever's it is: one that
/// another app ships for itself can end this one. Windows has the other.
fn instance_options() -> wgpu::InstanceDescriptor {
    let mut options = wgpu::InstanceDescriptor::new_without_display_handle();
    options.flags = wgpu::InstanceFlags::empty();
    options.backend_options.dx12.shader_compiler = wgpu::Dx12Compiler::Fxc;
    options
}

impl Gpu {
    /// The device in use, or a new one. It goes with its last stage.
    fn shared() -> Result<Arc<Self>, String> {
        let mut shared = SHARED.lock().unwrap();
        if let Some(gpu) = shared.upgrade().filter(|g| !g.lost.load(Ordering::Relaxed)) {
            return Ok(gpu);
        }
        let gpu = Arc::new(smol::block_on(Self::open())?);
        *shared = Arc::downgrade(&gpu);
        Ok(gpu)
    }

    async fn open() -> Result<Self, String> {
        let instance = wgpu::Instance::new(instance_options());
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                ..Default::default()
            })
            .await
            .map_err(|e| format!("no GPU to draw the theme's layers with: {e}"))?;
        // A GPU played by the CPU (a virtual machine) would cost far more
        // than what the window draws by itself.
        if adapter.get_info().device_type == wgpu::DeviceType::Cpu {
            return Err("no GPU to draw the theme's layers with, only software".into());
        }
        // Without it each write goes through a copy and a pass of its own.
        let mappable = adapter
            .features()
            .contains(wgpu::Features::MAPPABLE_PRIMARY_BUFFERS)
            && adapter.get_info().device_type == wgpu::DeviceType::IntegratedGpu;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("theme layers"),
                required_features: if mappable {
                    wgpu::Features::MAPPABLE_PRIMARY_BUFFERS
                } else {
                    wgpu::Features::empty()
                },
                required_limits: wgpu::Limits::downlevel_defaults()
                    .using_resolution(adapter.limits()),
                memory_hints: wgpu::MemoryHints::MemoryUsage,
                ..Default::default()
            })
            .await
            .map_err(|e| format!("the GPU can't draw the theme's layers: {e}"))?;
        let lost = Arc::new(AtomicBool::new(false));
        let gone = lost.clone();
        device.set_device_lost_callback(move |_, _| gone.store(true, Ordering::Relaxed));
        // Without a handler wgpu panics, which would take the app with it.
        let error = Arc::new(Mutex::new(None));
        let first = error.clone();
        device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
            first.lock().unwrap().get_or_insert(e.to_string());
        }));

        let both = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let layout = |entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: None,
                entries,
            })
        };
        let scene_layout = layout(&[
            uniform_entry(0, both),
            sampler_entry(1),
            texture_entry(2),
            uniform_entry(3, both),
        ]);
        let layer_layout = layout(&[uniform_entry(0, both), texture_entry(1), texture_entry(2)]);
        let post_layout = layout(&[
            uniform_entry(0, wgpu::ShaderStages::FRAGMENT),
            sampler_entry(1),
            texture_entry(2),
            texture_entry(3),
            texture_entry(4),
        ]);
        let joined = |layouts: &[Option<&wgpu::BindGroupLayout>]| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: None,
                bind_group_layouts: layouts,
                immediate_size: 0,
            })
        };
        let layers = joined(&[Some(&scene_layout), Some(&layer_layout)]);
        let posts = joined(&[Some(&post_layout)]);
        let module = |label, source: String| {
            device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            })
        };
        let kit = module(
            "layers",
            format!(
                "{}\n{}\n{}",
                wgsl::KIT,
                include_str!("layers.wgsl"),
                include_str!("effects.wgsl")
            ),
        );
        let post = module("post", include_str!("post.wgsl").to_string());
        let after = |fragment, format, blend| {
            pipeline(
                &device,
                Draws {
                    layout: &posts,
                    vertex: (&post, "whole"),
                    fragment: (&post, fragment),
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    format,
                    blend,
                },
            )
        };
        let bright = after("bright", LIGHT, None);
        let spread = after("spread", LIGHT, None);
        let finish_pixels = after("finish_pixels", PIXELS, None);
        let finish_screen = after("finish_screen", SCREEN, None);
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let blank = device
            .create_texture(&texture(
                (1, 1),
                PIXELS,
                wgpu::TextureUsages::TEXTURE_BINDING,
            ))
            .create_view(&Default::default());
        // Said here, or it would be taken for a mistake in a theme's layer.
        if let Some(error) = error.lock().unwrap().take() {
            return Err(format!("the GPU can't draw layers: {error}"));
        }
        Ok(Self {
            scene_layout,
            layer_layout,
            post_layout,
            layers,
            sampler,
            kit,
            bright,
            spread,
            finish_pixels,
            finish_screen,
            blank,
            lost,
            mappable,
            error,
            instance,
            adapter,
            device,
            queue,
        })
    }

    fn uniform(&self, floats: &[f32]) -> wgpu::Buffer {
        self.device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: &bytes(floats),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            })
    }

    /// A buffer of `count` floats that [`Self::write`] fills every frame.
    fn per_frame(&self, count: usize) -> wgpu::Buffer {
        use wgpu::BufferUsages as U;
        let write = if self.mappable {
            U::MAP_WRITE | U::COPY_DST
        } else {
            U::COPY_DST
        };
        self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: count as u64 * 4,
            usage: U::UNIFORM | write,
            mapped_at_creation: false,
        })
    }

    /// Fill `buffer`. The frame that last read it is done: each is waited
    /// for ([`Self::finish`]).
    fn write(&self, buffer: &wgpu::Buffer, floats: &[f32]) {
        let bytes = bytes(floats);
        if !self.mappable {
            return self.queue.write_buffer(buffer, 0, &bytes);
        }
        buffer.map_async(wgpu::MapMode::Write, .., |_| {});
        let _ = self.device.poll(wgpu::PollType::Poll);
        let mapped = buffer
            .get_mapped_range_mut(..)
            .map(|mut mapped| mapped.copy_from_slice(&bytes))
            .is_ok();
        buffer.unmap();
        // A frame that took too long may still be reading it: the queue
        // writes it after that one.
        if !mapped {
            self.queue.write_buffer(buffer, 0, &bytes);
        }
    }

    /// A layer's group: its values, its picture and an effect's mask.
    fn bind(
        &self,
        values: &wgpu::Buffer,
        art: &wgpu::TextureView,
        mask: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.layer_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: values.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(art),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(mask),
                },
            ],
        })
    }

    /// A pipeline for one of the app's own layers.
    fn own(&self, vertex: &str, fragment: &str, blend: Blend) -> wgpu::RenderPipeline {
        self.layer(&self.kit, vertex, fragment, blend, LIGHT)
    }

    fn layer(
        &self,
        module: &wgpu::ShaderModule,
        vertex: &str,
        fragment: &str,
        blend: Blend,
        format: wgpu::TextureFormat,
    ) -> wgpu::RenderPipeline {
        pipeline(
            &self.device,
            Draws {
                layout: &self.layers,
                vertex: (module, vertex),
                fragment: (module, fragment),
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                format,
                blend: Some(blending(blend)),
            },
        )
    }

    fn picture(&self, size: (u32, u32), format: wgpu::TextureFormat, data: &[u8]) -> wgpu::Texture {
        let picture = self.device.create_texture(&texture(
            size,
            format,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        ));
        self.fill(&picture, size, data);
        picture
    }

    fn fill(&self, picture: &wgpu::Texture, (width, height): (u32, u32), data: &[u8]) {
        self.queue.write_texture(
            picture.as_image_copy(),
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 4),
                rows_per_image: None,
            },
            extent((width, height)),
        );
    }

    /// A post pass's group: its values in `frame` and the pictures it reads.
    fn reading(
        &self,
        frame: &wgpu::Buffer,
        picture: &wgpu::TextureView,
        light: &wgpu::TextureView,
        wide: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.post_layout,
            entries: &[
                entry(0, part(frame, POST_AT, POST_FLOATS)),
                entry(1, wgpu::BindingResource::Sampler(&self.sampler)),
                entry(2, wgpu::BindingResource::TextureView(picture)),
                entry(3, wgpu::BindingResource::TextureView(light)),
                entry(4, wgpu::BindingResource::TextureView(wide)),
            ],
        })
    }

    /// Have the GPU do `encoder`'s work, `then` what waits for it, and wait:
    /// how long it took, or what went wrong.
    fn finish(
        &self,
        encoder: wgpu::CommandEncoder,
        then: impl FnOnce(),
    ) -> Result<Duration, String> {
        let started = Instant::now();
        let submitted = self.queue.submit([encoder.finish()]);
        then();
        let waited = self.device.poll(wgpu::PollType::Wait {
            submission_index: submitted,
            timeout: Some(TIMEOUT),
        });
        let took = started.elapsed();
        if let Some(error) = self.trouble() {
            return Err(error);
        }
        waited.map_err(|e| format!("{LATE} {} s: {e}", TIMEOUT.as_secs()))?;
        Ok(took)
    }

    /// What `make` makes, or what the GPU says against it. Only of what this
    /// thread does meanwhile: a preview and the window share the device.
    fn attempt<T>(&self, make: impl FnOnce() -> T) -> Result<T, String> {
        let broken = self.device.push_error_scope(wgpu::ErrorFilter::Internal);
        let refused = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let made = make();
        let refused = smol::block_on(refused.pop());
        let broken = smol::block_on(broken.pop());
        match refused.or(broken) {
            Some(error) => Err(error.to_string()),
            None => Ok(made),
        }
    }

    /// What went wrong since it was last asked.
    fn trouble(&self) -> Option<String> {
        if self.lost.load(Ordering::Relaxed) {
            return Some("the GPU went away".into());
        }
        self.error.lock().unwrap().take()
    }
}

fn extent((width, height): (u32, u32)) -> wgpu::Extent3d {
    wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    }
}

fn texture(
    size: (u32, u32),
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> wgpu::TextureDescriptor<'static> {
    wgpu::TextureDescriptor {
        label: None,
        size: extent(size),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        texture_binding_view_dimension: None,
        view_formats: &[],
    }
}

/// One draw: a layer, or a part of the ground under them.
struct Quad {
    pipeline: wgpu::RenderPipeline,
    group: wgpu::BindGroup,
    /// Particles, or 1.
    count: u32,
    /// It reads what is drawn under it.
    below: bool,
    /// Drawn on its own first, then laid over the layers under it.
    soft: Option<Soft>,
}

/// A layer drawn into a picture of its own.
struct Soft {
    /// How large, as a share of each side.
    share: f32,
    /// What lays it over the rest, and with which values.
    pipeline: wgpu::RenderPipeline,
    values: wgpu::Buffer,
    /// It never changes: once drawn, it is kept.
    still: bool,
}

/// A layer's uniform before its own values.
#[derive(Clone, Copy)]
struct Place {
    area: [f32; 4],
    opacity: f32,
    feather: f32,
    depth: f32,
    multiply: bool,
    pinned: bool,
}

impl Place {
    /// All of `area`, as it is.
    fn plain(area: [f32; 4]) -> Self {
        Self {
            area,
            opacity: 1.,
            feather: 0.,
            depth: 0.,
            multiply: false,
            pinned: false,
        }
    }

    fn floats(&self, values: &[[f32; 4]]) -> Vec<f32> {
        let mut floats = Vec::with_capacity(LAYER_FLOATS);
        floats.extend(self.area);
        floats.extend([
            self.opacity,
            self.feather,
            self.depth,
            f32::from(u8::from(self.multiply)),
            f32::from(u8::from(self.pinned)),
            0.,
            0.,
            0.,
        ]);
        floats.extend(values.iter().flatten());
        floats.resize(LAYER_FLOATS, 0.);
        floats
    }
}

const WINDOW: [f32; 4] = [0., 0., 1., 1.];

impl Quad {
    fn new(
        gpu: &Gpu,
        pipeline: wgpu::RenderPipeline,
        place: Place,
        values: &[[f32; 4]],
        art: Option<&wgpu::TextureView>,
    ) -> Self {
        let values = gpu.uniform(&place.floats(values));
        let group = gpu.bind(&values, art.unwrap_or(&gpu.blank), &gpu.blank);
        Self {
            pipeline,
            group,
            count: 1,
            below: false,
            soft: None,
        }
    }
}

fn gradient_values(
    radial: bool,
    angle: f32,
    center: [f32; 2],
    radius: f32,
    eye: bool,
    stops: &[(u32, f32)],
) -> Vec<[f32; 4]> {
    let mut values = vec![
        [
            f32::from(u8::from(radial)),
            angle.to_radians(),
            center[0],
            center[1],
        ],
        [radius, stops.len() as f32, f32::from(u8::from(eye)), 0.],
    ];
    values.extend(stops.iter().map(|(color, stop)| {
        let [r, g, b, _] = channels(*color);
        [r, g, b, *stop]
    }));
    values
}

/// What is under the layers when the stage covers the window: the theme's
/// sky, its picture, the picture's effects, and how much it is dimmed.
struct Ground {
    quads: Vec<Quad>,
    /// The effects on the picture, with how fast each goes.
    effects: Vec<(Quad, Effect)>,
    /// The layers and the finish the picture calls for, when the theme
    /// leaves them to it.
    ambience: Option<(Vec<backdrop_layers::Layer>, Post)>,
    dim: Option<Quad>,
}

/// What a stage needs, from the theme and the window.
#[derive(Clone)]
pub struct StageSetup {
    pub layers: Arc<LayerSource>,
    /// The stage draws the theme's sky and picture too; otherwise it is
    /// see-through and lies over what the window draws (a video, a GIF).
    pub covers: bool,
    pub sky: Vec<u32>,
    /// The theme's picture and how blurred the window shows it.
    pub picture: Option<(Arc<gpui_kit::Image>, f32)>,
    /// On the picture, when the stage draws it.
    pub effects: Vec<Effect>,
    pub dim: f32,
    /// The theme's colors in `gentle_core::backdrop_layers::TONES`' order.
    pub tones: [u32; 8],
}

/// What the window's own choices do to the finished picture: how much its
/// middle is calmed toward the background, and all of it (the Blur slider
/// over what moves), 0 to 1 each.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Look {
    pub veil: f32,
    pub fade: f32,
}

/// The moment a frame shows.
#[derive(Clone, Copy)]
pub struct Moment {
    /// The window in logical pixels.
    pub size: (f32, f32),
    pub time: f64,
    /// Where the theme's picture is, `[x, y, w, h]` in logical pixels.
    pub picture: Option<[f32; 4]>,
    /// -1 to 1 from the window's middle.
    pub pointer: (f32, f32),
    pub app: AppState,
    pub look: Look,
}

/// A frame, and how long the GPU took over it.
pub struct Drawn {
    /// BGRA with straight alpha, as GPUI takes it.
    pub pixels: image::RgbaImage,
    pub gpu: Duration,
}

/// Where a frame went.
pub enum Shown {
    /// To the screen, under the window's contents.
    Screen,
    /// Nowhere: the window is covered.
    Covered,
    /// For the window to paint.
    Pixels(Arc<RenderImage>),
}

/// The layer under the window's contents that frames are drawn to.
struct Screen {
    surface: wgpu::Surface<'static>,
    size: (u32, u32),
}

/// What a frame is drawn into, for one size.
struct Targets {
    size: (u32, u32),
    canvas: wgpu::Texture,
    view: wgpu::TextureView,
    /// A copy of the canvas for layers that read what is below.
    under: Option<wgpu::Texture>,
    /// Per layer drawn smaller: where to, and what lays it over the rest.
    soft: Vec<Option<(wgpu::TextureView, wgpu::BindGroup)>>,
    /// The layers that never change are drawn.
    kept: bool,
    scene_group: wgpu::BindGroup,
    /// The light gathered, then spread: where to, and what each reads.
    bloom: Option<[(wgpu::TextureView, wgpu::BindGroup); 2]>,
    finish_group: wgpu::BindGroup,
    /// What the pixels are read back through, once a frame asks for them.
    read: Option<(wgpu::Texture, wgpu::Buffer)>,
}

/// Bytes per row of a copy out of a texture: wgpu wants multiples of 256.
fn padded(width: u32) -> u32 {
    (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
}

/// A theme's layers, ready to draw.
pub struct Stage {
    gpu: Arc<Gpu>,
    ground: Option<Ground>,
    layers: Vec<Quad>,
    post: Post,
    /// The scene's values, and the post's from [`POST_AT`].
    frame: wgpu::Buffer,
    theme: wgpu::Buffer,
    bg: [f32; 4],
    targets: Option<Targets>,
    screen: Option<Screen>,
    /// The last draw, when the ground alone is drawn straight to the
    /// screen: no layers, and nothing done to the finished picture.
    calm: Option<Quad>,
    /// Which of [`SCALES`] frames are drawn at.
    scale: usize,
    /// A running average of what a frame takes the GPU.
    cost: Duration,
}

impl Stage {
    /// The stage for `setup`, with what is wrong in its layers (the others
    /// draw), or why none can be drawn. `layer`: where frames go to the
    /// screen, if anywhere.
    pub fn new(setup: &StageSetup, layer: Option<&Layer>) -> Result<(Self, Vec<String>), String> {
        let gpu = Gpu::shared()?;
        let mut notes = setup.layers.notes.clone();
        let direct = layer.is_some()
            && setup.covers
            && setup.picture.is_some()
            && setup.layers.stage == Default::default();
        let format = if direct { SCREEN } else { LIGHT };
        let mut ground = setup.covers.then(|| ground(&gpu, setup, format));
        let calm = direct.then(|| {
            let pipeline = gpu.layer(&gpu.kit, "kit_whole", "calm_fs", Blend::Normal, format);
            Quad::new(&gpu, pipeline, Place::plain(WINDOW), &[], None)
        });
        let screen = layer
            .map(|layer| layer.surface(&gpu.instance))
            .transpose()?
            .map(|surface| Screen {
                surface,
                size: (0, 0),
            });
        let mut names = Vec::new();
        let mut layers = Vec::new();
        // Under the theme's own, what its picture calls for.
        let (auto, finish) = ground
            .as_mut()
            .and_then(|g| g.ambience.take())
            .unwrap_or_default();
        let auto: Vec<(backdrop_layers::Layer, Art)> = auto
            .into_iter()
            .map(|layer| {
                let art = match &layer.kind {
                    Kind::Shader {
                        source: ShaderSource::Named(name),
                        ..
                    } => builtin_shader(name).map_or(Art::None, |code| Art::Shader {
                        name: name.clone(),
                        code: code.into(),
                    }),
                    _ => Art::None,
                };
                (layer, art)
            })
            .collect();
        let own = setup.layers.stage.layers.iter().zip(&setup.layers.art);
        for (layer, art) in auto.iter().map(|(layer, art)| (layer, art)).chain(own) {
            let at = &layer.at;
            let place = Place {
                area: layer.area,
                opacity: layer.opacity,
                feather: layer.feather,
                depth: layer.depth,
                multiply: layer.blend == Blend::Multiply,
                pinned: layer.pinned,
            };
            let accent = setup.tones[3];
            let quad = match (&layer.kind, art) {
                (Kind::Gradient(g), _) => {
                    let stops: Vec<(u32, f32)> = g
                        .colors
                        .iter()
                        .copied()
                        .zip(g.stops.iter().copied())
                        .collect();
                    let values =
                        gradient_values(g.radial, g.angle, g.center, g.radius, true, &stops);
                    let pipeline = gpu.own("kit_quad", "gradient_fs", layer.blend);
                    Quad::new(&gpu, pipeline, place, &values, None)
                }
                (Kind::Particles(p), _) => {
                    let colors: &[u32] = if p.colors.is_empty() {
                        &[accent]
                    } else {
                        &p.colors[..p.colors.len().min(MAX_COLORS)]
                    };
                    let mut values = vec![
                        [p.size[0], p.size[1], p.speed[0], p.speed[1]],
                        [
                            p.direction[0],
                            p.direction[1],
                            p.spread.to_radians(),
                            p.sway,
                        ],
                        [p.spin, p.twinkle, p.softness, f32::from(p.shape as u8)],
                        [p.alpha[0], p.alpha[1], colors.len() as f32, p.seed],
                    ];
                    values.extend(colors.iter().map(|c| channels(*c)));
                    let pipeline = gpu.own("speck_vs", "speck_fs", layer.blend);
                    let mut quad = Quad::new(&gpu, pipeline, place, &values, None);
                    quad.count = p.count;
                    quad
                }
                (Kind::Image { contain, sway, .. }, Art::Picture(image)) => {
                    let Some((view, shape)) = uploaded(&gpu, &image.bytes, 0.) else {
                        notes.push(format!("{at}.image: can't be read as a picture; not drawn"));
                        continue;
                    };
                    let values = [[shape, f32::from(u8::from(*contain)), *sway, 0.]];
                    let pipeline = gpu.own("kit_quad", "image_fs", layer.blend);
                    Quad::new(&gpu, pipeline, place, &values, Some(&view))
                }
                (
                    Kind::Shader {
                        params,
                        detail: asked,
                        ..
                    },
                    Art::Shader { name, code },
                ) => {
                    let shader = match wgsl::compile(name, code, params) {
                        Ok(shader) => shader,
                        Err(error) => {
                            notes.push(format!("{at}.shader: not drawn.\n{error}"));
                            continue;
                        }
                    };
                    notes.extend(shader.notes.iter().map(|note| format!("{at}.{note}")));
                    // One that reads what is under it, or multiplies it, is
                    // drawn in place.
                    let share = asked.unwrap_or_else(|| detail(code));
                    // Pinned, it goes where the camera takes the picture: a
                    // kept drawing would stay behind.
                    let still = still(code) && !layer.pinned;
                    let apart = !shader.below && layer.blend != Blend::Multiply;
                    let soft = (apart && (share < 1. || still)).then(|| Soft {
                        share,
                        pipeline: gpu.own("kit_whole", "soft_fs", layer.blend),
                        values: gpu.uniform(&Place::plain(WINDOW).floats(&[[
                            if still { layer.depth } else { 0. },
                            0.,
                            0.,
                            0.,
                        ]])),
                        still,
                    });
                    // Kept, it moves where it is laid, not where it is drawn.
                    let place = Place {
                        depth: if soft.as_ref().is_some_and(|s| s.still) {
                            0.
                        } else {
                            place.depth
                        },
                        ..place
                    };
                    let blend = if soft.is_some() {
                        Blend::Normal
                    } else {
                        layer.blend
                    };
                    let made = gpu.attempt(|| {
                        let source =
                            wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(shader.module));
                        let module =
                            gpu.device
                                .create_shader_module(wgpu::ShaderModuleDescriptor {
                                    label: Some(name),
                                    source,
                                });
                        gpu.layer(&module, "kit_quad", "shader_fs", blend, LIGHT)
                    });
                    let pipeline = match made {
                        Ok(pipeline) => pipeline,
                        Err(error) => {
                            notes.push(format!("{at}.shader: the GPU refused it.\n{error}"));
                            continue;
                        }
                    };
                    let mut quad = Quad::new(&gpu, pipeline, place, &shader.values, None);
                    quad.below = shader.below;
                    quad.soft = soft;
                    quad
                }
                // Its file is missing: `model` has said so.
                _ => continue,
            };
            names.push(at.clone());
            layers.push(quad);
        }
        let post = match setup.layers.stage.post {
            post if post == Post::default() => finish,
            post => post,
        };
        let tones: Vec<f32> = setup.tones.iter().flat_map(|c| channels(*c)).collect();
        let mut stage = Self {
            frame: gpu.per_frame(POST_AT + POST_FLOATS),
            theme: gpu.uniform(&tones),
            bg: channels(setup.tones[0]),
            ground,
            layers,
            post,
            targets: None,
            screen,
            calm,
            scale: 0,
            cost: Duration::ZERO,
            gpu,
        };
        stage.leave_out_heavy(&names, &mut notes)?;
        Ok((stage, notes))
    }

    /// Give back what frames are drawn into: nothing is drawn for a while.
    pub fn rest(&mut self) {
        self.targets = None;
    }

    /// How many layers it draws.
    pub fn count(&self) -> usize {
        self.layers.len()
    }

    /// Draw a tiny frame and drop the layers that take too long even there.
    fn leave_out_heavy(&mut self, names: &[String], notes: &mut Vec<String>) -> Result<(), String> {
        let moment = Moment {
            size: (TRIAL.0 as f32 * 20., TRIAL.1 as f32 * 20.),
            time: 20.,
            picture: None,
            pointer: (0., 0.),
            app: AppState::default(),
            look: Look::default(),
        };
        // Nothing in the ground is a theme's code.
        if self.layers.is_empty() {
            return Ok(());
        }
        // The first frame also waits for the driver to finish the pipelines.
        self.trial(&moment, None)?;
        if self.trial(&moment, None)? > TRIAL_LIMIT {
            let mut kept = Vec::new();
            for (i, name) in names.iter().enumerate() {
                let took = self.trial(&moment, Some(i))?;
                kept.push(took <= TRIAL_LIMIT);
                if took > TRIAL_LIMIT {
                    notes.push(format!(
                        "{name}: far too heavy to draw ({} ms for a {} x {} picture); left out",
                        took.as_millis(),
                        TRIAL.0,
                        TRIAL.1
                    ));
                }
            }
            let mut kept = kept.into_iter();
            self.layers.retain(|_| kept.next().unwrap_or(true));
        }
        self.targets = None;
        Ok(())
    }

    /// How long a tiny frame takes with every shader in it drawn, also those
    /// that are kept from then on: the quickest of [`TRIES`], or the first
    /// that is quick enough. One the GPU doesn't finish in time is too slow,
    /// and isn't tried again behind itself.
    fn trial(&mut self, moment: &Moment, only: Option<usize>) -> Result<Duration, String> {
        let mut best = TIMEOUT;
        for _ in 0..TRIES {
            if let Some(targets) = &mut self.targets {
                targets.kept = false;
            }
            match self.draw(TRIAL, moment, only) {
                Ok(drawn) => best = best.min(drawn.gpu),
                Err(error) if error.starts_with(LATE) => {
                    // The GPU still writes into them. The next one isn't to
                    // pay for this: let it end, for as long again.
                    self.targets = None;
                    let _ = self.gpu.device.poll(wgpu::PollType::Wait {
                        submission_index: None,
                        timeout: Some(TIMEOUT),
                    });
                    break;
                }
                Err(error) => return Err(error),
            }
            if best <= TRIAL_LIMIT {
                break;
            }
        }
        Ok(best)
    }

    /// The pixels a frame of a `size` window is drawn at now.
    fn pixels(&self, (width, height): (f32, f32)) -> (u32, u32) {
        let fit = (MAX_PIXELS / (width * height)).sqrt().min(1.) * SCALES[self.scale];
        // Even, as a surface's color plane is half as large.
        let side = |n: f32| ((n * fit / 2.).round() as u32 * 2).clamp(16, 8192);
        (side(width), side(height))
    }

    /// Draw `moment` and read its pixels.
    pub fn render(&mut self, moment: &Moment) -> Result<Drawn, String> {
        self.draw(self.pixels(moment.size), moment, None)
    }

    /// Draw `moment` for the window, and how long the GPU took.
    pub fn show(&mut self, moment: &Moment) -> Result<(Shown, Duration), String> {
        // The first frame at a size also draws what is kept from then on: it
        // says nothing of what the next ones take.
        let first = self.targets.as_ref().is_none_or(|t| !t.kept);
        let (shown, took) = if self.screen.is_some() {
            match self.present(moment)? {
                Some(took) => (Shown::Screen, took),
                None => return Ok((Shown::Covered, Duration::ZERO)),
            }
        } else {
            let drawn = self.render(moment)?;
            let frame = image::Frame::new(drawn.pixels);
            let image = Arc::new(RenderImage::new(vec![frame]));
            (Shown::Pixels(image), drawn.gpu)
        };
        if first {
            return Ok((shown, took));
        }
        self.cost = if self.cost.is_zero() {
            took
        } else {
            (self.cost * 7 + took) / 8
        };
        Ok((shown, took))
    }

    /// Draw `moment` to the screen; `None` while the window is covered.
    fn present(&mut self, moment: &Moment) -> Result<Option<Duration>, String> {
        use wgpu::CurrentSurfaceTexture as Next;
        let size = self.pixels(moment.size);
        let gpu = self.gpu.clone();
        let Some(screen) = &mut self.screen else {
            return Ok(None);
        };
        if screen.size != size {
            let can = screen.surface.get_capabilities(&gpu.adapter);
            // See-through until the first frame, where the system allows it.
            let clear = wgpu::CompositeAlphaMode::PostMultiplied;
            screen.surface.configure(
                &gpu.device,
                &wgpu::SurfaceConfiguration {
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                    format: SCREEN,
                    // As GPUI's own layer.
                    color_space: wgpu::SurfaceColorSpace::Srgb,
                    width: size.0,
                    height: size.1,
                    present_mode: wgpu::PresentMode::Fifo,
                    desired_maximum_frame_latency: 1,
                    alpha_mode: if can.alpha_modes.contains(&clear) {
                        clear
                    } else {
                        wgpu::CompositeAlphaMode::Auto
                    },
                    view_formats: Vec::new(),
                },
            );
            screen.size = size;
        }
        let frame = match screen.surface.get_current_texture() {
            Next::Success(frame) | Next::Suboptimal(frame) => frame,
            Next::Occluded | Next::Timeout => return Ok(None),
            Next::Outdated | Next::Lost => {
                screen.size = (0, 0);
                return Ok(None);
            }
            Next::Validation => {
                return Err(gpu.trouble().unwrap_or("no frame to draw to".into()));
            }
        };
        let view = frame.texture.create_view(&Default::default());
        let mut encoder = self.encode(size, moment, None, Some(&view));
        if let Some(targets) = self.targets.as_ref().filter(|_| self.calm.is_none()) {
            let group = &targets.finish_group;
            fullscreen(&mut encoder, &view, ANEW, &gpu.finish_screen, group);
        }
        gpu.finish(encoder, || gpu.queue.present(frame)).map(Some)
    }

    /// Draw smaller from the next frame on when frames `period` apart take
    /// too much of the GPU; the average time a frame takes. It never grows
    /// back while it runs: going up and down would show.
    pub fn settle(&mut self, period: Duration) -> Duration {
        if self.cost > QUICK.max(period.mul_f64(GPU_SHARE)) && self.scale + 1 < SCALES.len() {
            self.scale += 1;
            // The next frames say what the new size costs.
            self.cost = Duration::ZERO;
        }
        self.cost
    }

    /// `moment` drawn into the targets, `size` pixels large, all but the
    /// last pass: every layer, or `only` one. A ground drawn straight to
    /// the screen goes to `out`, and is done.
    fn encode(
        &mut self,
        size: (u32, u32),
        moment: &Moment,
        only: Option<usize>,
        out: Option<&wgpu::TextureView>,
    ) -> wgpu::CommandEncoder {
        let (width, height) = moment.size;
        let place = moment.picture.map_or(WINDOW, |[x, y, w, h]| {
            [x / width, y / height, w / width, h / height]
        });
        let gpu = self.gpu.clone();
        let clear = wgpu::LoadOp::Clear(self.clear());
        // The old ones go first: both at once would be twice the memory.
        let targets = match self.targets.take().filter(|t| t.size == size) {
            Some(targets) => targets,
            None => self.targets(size),
        };
        let targets = self.targets.insert(targets);
        let mut frame = [0f32; POST_AT + POST_FLOATS];
        frame[..12].copy_from_slice(&[
            width,
            height,
            moment.time as f32,
            width / height,
            moment.pointer.0,
            moment.pointer.1,
            moment.app.context.unwrap_or(0.) as f32,
            f32::from(u8::from(moment.app.compacting)),
            place[0],
            place[1],
            place[2],
            place[3],
        ]);
        let effects = self.ground.iter().flat_map(|g| &g.effects);
        for (slot, (_, effect)) in frame[12..12 + MAX_EFFECTS].iter_mut().zip(effects) {
            *slot = cycles(effect, moment.time);
        }
        frame[SCENE_FLOATS - 4..SCENE_FLOATS - 2]
            .copy_from_slice(&[moment.look.veil, moment.look.fade]);
        let post = self.post;
        frame[POST_AT..].copy_from_slice(&[
            post.bloom,
            post.threshold,
            post.vignette,
            post.grain,
            post.exposure,
            post.contrast,
            post.saturation,
            post.temperature,
            post.aberration,
            f32::from(u8::from(self.ground.is_some())),
            (moment.time % 3600.) as f32,
            0.,
            self.bg[0],
            self.bg[1],
            self.bg[2],
            1.,
            moment.look.veil,
            moment.look.fade,
            0.,
            0.,
        ]);
        gpu.write(&self.frame, &frame);

        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let asked = |i: &usize| only.is_none_or(|only| only == *i);
        for (i, quad) in self.layers.iter().enumerate().filter(|(i, _)| asked(i)) {
            let kept = targets.kept && quad.soft.as_ref().is_some_and(|s| s.still);
            if let Some((view, _)) = targets.soft[i].as_ref().filter(|_| !kept) {
                let mut pass = pass(&mut encoder, view, ANEW);
                pass.set_bind_group(0, &targets.scene_group, &[]);
                pass.set_pipeline(&quad.pipeline);
                pass.set_bind_group(1, &quad.group, &[]);
                pass.draw(0..4, 0..1);
            }
        }
        // Each draw with the pipeline and picture that put it in place.
        let ground = self.ground.iter().flat_map(Ground::draws);
        let quads: Vec<Placed> = ground
            .map(Placed::of)
            .chain(
                self.layers
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| asked(i))
                    .map(|(i, quad)| match (&quad.soft, &targets.soft[i]) {
                        (Some(soft), Some((_, group))) => Placed {
                            pipeline: &soft.pipeline,
                            group,
                            count: 1,
                            below: false,
                        },
                        _ => Placed::of(quad),
                    }),
            )
            .chain(self.calm.iter().map(Placed::of))
            .collect();
        let canvas = out.filter(|_| self.calm.is_some()).unwrap_or(&targets.view);
        for (i, run) in runs(&quads).into_iter().enumerate() {
            if let Some(under) = targets
                .under
                .as_ref()
                .filter(|_| quads[run.clone()].first().is_some_and(|q| q.below))
            {
                encoder.copy_texture_to_texture(
                    targets.canvas.as_image_copy(),
                    under.as_image_copy(),
                    extent(size),
                );
            }
            let load = if i == 0 { clear } else { wgpu::LoadOp::Load };
            let mut pass = pass(&mut encoder, canvas, load);
            pass.set_bind_group(0, &targets.scene_group, &[]);
            for quad in &quads[run] {
                pass.set_pipeline(quad.pipeline);
                pass.set_bind_group(1, quad.group, &[]);
                pass.draw(0..4, 0..quad.count);
            }
        }
        for ((view, group), pipeline) in targets
            .bloom
            .iter()
            .flatten()
            .zip([&gpu.bright, &gpu.spread])
        {
            fullscreen(&mut encoder, view, ANEW, pipeline, group);
        }
        targets.kept = only.is_none();
        encoder
    }

    /// [`Self::encode`] with its pixels read back.
    fn draw(
        &mut self,
        size: (u32, u32),
        moment: &Moment,
        only: Option<usize>,
    ) -> Result<Drawn, String> {
        let mut encoder = self.encode(size, moment, only, None);
        let gpu = self.gpu.clone();
        let Some(targets) = &mut self.targets else {
            return Err("nothing to draw into".into());
        };
        let row = padded(size.0);
        let (result, read) = targets.read.get_or_insert_with(|| {
            use wgpu::TextureUsages as U;
            let result = texture(size, PIXELS, U::RENDER_ATTACHMENT | U::COPY_SRC);
            let read = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::from(row) * u64::from(size.1),
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            (gpu.device.create_texture(&result), read)
        });
        let view = result.create_view(&Default::default());
        fullscreen(
            &mut encoder,
            &view,
            ANEW,
            &gpu.finish_pixels,
            &targets.finish_group,
        );
        encoder.copy_texture_to_buffer(
            result.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: read,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            extent(size),
        );
        let took = gpu.finish(encoder, || read.map_async(wgpu::MapMode::Read, .., |_| {}))?;
        let mut pixels = Vec::with_capacity((size.0 * size.1 * 4) as usize);
        {
            let mapped = read.get_mapped_range(..).map_err(|e| e.to_string())?;
            for line in mapped.chunks_exact(row as usize) {
                pixels.extend_from_slice(&line[..size.0 as usize * 4]);
            }
        }
        read.unmap();
        let pixels =
            image::RgbaImage::from_raw(size.0, size.1, pixels).ok_or("a frame came back short")?;
        Ok(Drawn { pixels, gpu: took })
    }

    /// What the canvas starts as: the theme's background, or nothing.
    fn clear(&self) -> wgpu::Color {
        if self.ground.is_none() {
            return wgpu::Color::TRANSPARENT;
        }
        let [r, g, b, _] = self.bg.map(f64::from);
        wgpu::Color { r, g, b, a: 1. }
    }

    fn targets(&self, size: (u32, u32)) -> Targets {
        use wgpu::TextureUsages as U;
        let gpu = &*self.gpu;
        let make = |size, format, usage| gpu.device.create_texture(&texture(size, format, usage));
        let see = |t: &wgpu::Texture| t.create_view(&Default::default());
        let canvas = make(
            // Drawn straight to the screen, it is never drawn to.
            if self.calm.is_some() { (1, 1) } else { size },
            LIGHT,
            U::RENDER_ATTACHMENT | U::TEXTURE_BINDING | U::COPY_SRC,
        );
        let view = see(&canvas);
        let under = self
            .layers
            .iter()
            .any(|quad| quad.below)
            .then(|| make(size, LIGHT, U::TEXTURE_BINDING | U::COPY_DST));
        let under_view = under.as_ref().map(see);
        let soft = self
            .layers
            .iter()
            .map(|quad| {
                let soft = quad.soft.as_ref()?;
                let side = |n: u32| ((n as f32 * soft.share).round() as u32).max(8);
                let small = (side(size.0), side(size.1));
                let view = see(&make(
                    small,
                    LIGHT,
                    U::RENDER_ATTACHMENT | U::TEXTURE_BINDING,
                ));
                let group = gpu.bind(&soft.values, &view, &gpu.blank);
                Some((view, group))
            })
            .collect();
        let view_of = |view| wgpu::BindingResource::TextureView(view);
        let entry = |binding, resource| wgpu::BindGroupEntry { binding, resource };
        let scene_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &gpu.scene_layout,
            entries: &[
                entry(0, part(&self.frame, 0, SCENE_FLOATS)),
                entry(1, wgpu::BindingResource::Sampler(&gpu.sampler)),
                entry(2, view_of(under_view.as_ref().unwrap_or(&gpu.blank))),
                entry(3, self.theme.as_entire_binding()),
            ],
        });
        let blank = &gpu.blank;
        let bloom = (self.post.bloom > 0.).then(|| {
            // A quarter of each side, then half of that.
            let smaller = |i: u32| {
                let size = ((size.0 >> i).max(1), (size.1 >> i).max(1));
                see(&make(
                    size,
                    LIGHT,
                    U::RENDER_ATTACHMENT | U::TEXTURE_BINDING,
                ))
            };
            let (close, wide) = (smaller(2), smaller(3));
            let gather = gpu.reading(&self.frame, &view, blank, blank);
            let spread = gpu.reading(&self.frame, &close, blank, blank);
            [(close, gather), (wide, spread)]
        });
        let (close, wide) = match &bloom {
            Some([(close, _), (wide, _)]) => (close, wide),
            None => (blank, blank),
        };
        let finish_group = gpu.reading(&self.frame, &view, close, wide);
        Targets {
            size,
            canvas,
            view,
            under,
            soft,
            kept: false,
            scene_group,
            bloom,
            finish_group,
            read: None,
        }
    }
}

/// One draw onto the canvas.
struct Placed<'a> {
    pipeline: &'a wgpu::RenderPipeline,
    group: &'a wgpu::BindGroup,
    count: u32,
    below: bool,
}

impl<'a> Placed<'a> {
    fn of(quad: &'a Quad) -> Self {
        Self {
            pipeline: &quad.pipeline,
            group: &quad.group,
            count: quad.count,
            below: quad.below,
        }
    }
}

/// `quads` cut before each one that reads what is below it: the canvas is
/// copied there. Always at least one run, which clears the canvas.
fn runs(quads: &[Placed]) -> Vec<Range<usize>> {
    let mut starts: Vec<usize> = std::iter::once(0)
        .chain((0..quads.len()).filter(|i| quads[*i].below))
        .collect();
    // A first quad that reads below still needs the cleared canvas first.
    starts.push(quads.len());
    starts.windows(2).map(|pair| pair[0]..pair[1]).collect()
}

const ANEW: wgpu::LoadOp<wgpu::Color> = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);

/// One post pass over all of `view`.
fn fullscreen(
    encoder: &mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
    pipeline: &wgpu::RenderPipeline,
    group: &wgpu::BindGroup,
) {
    let mut pass = pass(encoder, view, load);
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, group, &[]);
    pass.draw(0..3, 0..1);
}

fn pass<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
) -> wgpu::RenderPass<'a> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: None,
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations {
                load,
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

/// An encoded picture on the GPU, and its width over its height.
fn uploaded(gpu: &Gpu, bytes: &[u8], blur: f32) -> Option<(wgpu::TextureView, f32)> {
    Picture::decode(bytes, blur).map(|picture| upload(gpu, picture))
}

/// A picture on the GPU, no wider than [`MAX_PICTURE`], and its width over
/// its height.
fn upload(gpu: &Gpu, picture: Picture) -> (wgpu::TextureView, f32) {
    let picture = picture.into_image();
    let shape = picture.width() as f32 / picture.height().max(1) as f32;
    let most = MAX_PICTURE as f32 / picture.width().max(picture.height()).max(1) as f32;
    let picture = if most < 1. {
        let side = |n: u32| ((n as f32 * most).round() as u32).max(1);
        let (w, h) = (side(picture.width()), side(picture.height()));
        image::imageops::resize(&picture, w, h, image::imageops::FilterType::Triangle)
    } else {
        picture
    };
    let texture = gpu.picture(picture.dimensions(), PIXELS, picture.as_raw());
    (texture.create_view(&Default::default()), shape)
}

/// `setup`'s ground, drawn to a `format` picture.
fn ground(gpu: &Gpu, setup: &StageSetup, format: wgpu::TextureFormat) -> Ground {
    let own = |fragment| gpu.layer(&gpu.kit, "kit_quad", fragment, Blend::Normal, format);
    let mut quads = Vec::new();
    let fill = |colors: &[u32], opacity: f32| {
        let last = (colors.len().max(2) - 1) as f32;
        let stops: Vec<(u32, f32)> = colors
            .iter()
            .enumerate()
            .map(|(i, c)| (*c, i as f32 / last))
            .collect();
        let place = Place {
            opacity,
            ..Place::plain(WINDOW)
        };
        // Mixed as the window mixes the sky, so both look the same.
        let values = gradient_values(false, 180., [0.5; 2], 1., false, &stops);
        let pipeline = own("gradient_fs");
        Quad::new(gpu, pipeline, place, &values, None)
    };
    if !setup.sky.is_empty() {
        // The uniform holds 14 colors after the gradient's own two rows.
        quads.push(fill(&setup.sky[..setup.sky.len().min(14)], 1.));
    }
    let mut has_picture = false;
    let mut effects = Vec::new();
    let mut ambience = None;
    if let Some(decoded) = setup
        .picture
        .as_ref()
        .and_then(|(image, blur)| Picture::decode(&image.bytes, *blur))
    {
        let auto = setup.layers.stage.auto;
        let prepared = Effects::looking(
            decoded,
            &setup.effects,
            auto || setup.effects.iter().any(|e| e.key.is_some()),
        );
        ambience = prepared.found().filter(|_| auto).map(|found| {
            (
                backdrop_layers::ambience(found),
                backdrop_layers::ambient_post(found),
            )
        });
        let maps = prepared.maps();
        let (view, shape) = upload(gpu, prepared.into_picture());
        has_picture = true;
        quads.push(plain_picture(gpu, own("image_fs"), &view));
        let pipeline = own("effect_fs");
        effects = maps
            .into_iter()
            .enumerate()
            .map(|(i, map)| {
                (
                    effect_quad(gpu, pipeline.clone(), &map, i, (&view, shape)),
                    map.effect,
                )
            })
            .collect();
    }
    let dim = (has_picture && setup.dim > 0.).then(|| fill(&[setup.tones[0]], setup.dim));
    Ground {
        quads,
        effects,
        ambience,
        dim,
    }
}

/// The theme's picture, `view`, where the camera puts it.
fn plain_picture(gpu: &Gpu, pipeline: wgpu::RenderPipeline, view: &wgpu::TextureView) -> Quad {
    Quad::new(
        gpu,
        pipeline,
        Place {
            pinned: true,
            ..Place::plain(WINDOW)
        },
        &[[1., 0., 0., 1.]],
        Some(view),
    )
}

/// An effect over its region of the picture (`view`, `shape` times as wide
/// as high), which it follows.
fn effect_quad(
    gpu: &Gpu,
    pipeline: wgpu::RenderPipeline,
    map: &Map,
    which: usize,
    (view, shape): (&wgpu::TextureView, f32),
) -> Quad {
    let (kind, direction, waves, more) = match map.effect.kind {
        EffectKind::Flow { direction } => (0., direction, 0., 0.),
        EffectKind::Sway { scale, ratio } => (1., (0., 0.), scale, ratio),
        EffectKind::Light { flicker, .. } => (2., (0., 0.), 0., flicker),
    };
    let values = [
        [kind, map.effect.strength, waves, more],
        [direction.0, direction.1, which as f32, map.tall],
        [shape, f32::from(u8::from(map.led)), 0., 0.],
    ];
    let place = Place {
        pinned: true,
        ..Place::plain(map.area)
    };
    let mask = gpu
        .picture((map.width, map.height), PIXELS, &map.rgba)
        .create_view(&Default::default());
    let values = gpu.uniform(&place.floats(&values));
    Quad {
        pipeline,
        group: gpu.bind(&values, view, &mask),
        count: 1,
        below: false,
        soft: None,
    }
}

/// How many cycles an effect has gone through at scene time `t`, less the
/// whole rounds after which it repeats: as a small number it keeps its
/// precision however long the theme has run.
fn cycles(effect: &Effect, t: f64) -> f32 {
    let round = match effect.kind {
        // Its waves go 1, 1.3 and 0.23 times per cycle.
        EffectKind::Flow { .. } | EffectKind::Sway { .. } => 100.,
        // Noise: it never repeats, and jumps unseen once in a long while.
        EffectKind::Light { .. } => 1000.,
    };
    (t * f64::from(effect.speed)).rem_euclid(round) as f32
}

impl Ground {
    fn draws(&self) -> impl Iterator<Item = &Quad> {
        self.quads
            .iter()
            .chain(self.effects.iter().map(|(quad, _)| quad))
            .chain(&self.dim)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::backdrop::model;
    use serde_json::{Value, json};

    const SIZE: (f32, f32) = (160., 100.);

    /// `dxcompiler.dll` isn't ours, nor part of Windows.
    #[test]
    fn no_shader_compiler_is_looked_for_in_the_path() {
        let compiler = instance_options().backend_options.dx12.shader_compiler;
        assert!(matches!(compiler, wgpu::Dx12Compiler::Fxc), "{compiler:?}");
    }

    /// A setup for `background`, or `None` on a machine without a GPU (a CI
    /// runner), where nothing can be drawn.
    fn setup(background: Value, covers: bool) -> Option<StageSetup> {
        if let Err(error) = Gpu::shared() {
            eprintln!("skipped: {error}");
            return None;
        }
        let theme = json!({ "background": background });
        let hex = |v: &Value| u32::from_str_radix(v.as_str()?.strip_prefix('#')?, 16).ok();
        let backdrop = model::parse(&theme, None, hex).unwrap();
        Some(StageSetup {
            layers: backdrop.layers.unwrap(),
            covers,
            sky: backdrop.sky,
            picture: backdrop.image.map(|image| (image, 0.)),
            effects: backdrop.effects,
            dim: backdrop.dim,
            tones: [0x101820, 0, 0, 0xff0000, 0, 0, 0, 0],
        })
    }

    fn moment(time: f64) -> Moment {
        Moment {
            size: SIZE,
            time,
            picture: None,
            pointer: (0., 0.),
            app: AppState::default(),
            look: Look::default(),
        }
    }

    /// The pixel at (x, y) as RGBA.
    fn at(frame: &Drawn, x: u32, y: u32) -> [u8; 4] {
        let [b, g, r, a] = frame.pixels.get_pixel(x, y).0;
        [r, g, b, a]
    }

    fn close(a: [u8; 4], b: [u8; 4]) -> bool {
        a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 3)
    }

    #[test]
    fn draws_the_ground_then_each_layer_in_its_area_and_blend() {
        let flat =
            |color: &str| format!("fn paint(uv: vec2f) -> vec4f {{ return vec4f({color}); }}");
        let Some(setup) = setup(
            json!({"sky": ["#204060"], "layers": [
                {"type": "shader", "shaderCode": flat("1.0, 0.5, 0.0, 1.0"), "area": [0, 0, 0.25, 1]},
                {"type": "shader", "shaderCode": flat("0.25, 0.0, 0.0, 1.0"), "area": [0.25, 0, 0.25, 1], "blend": "add"},
                {"type": "shader", "shaderCode": flat("0.0, 1.0, 1.0, 1.0"), "area": [0.5, 0, 0.25, 1], "blend": "multiply"}
            ]}),
            true,
        ) else {
            return;
        };
        let (mut stage, notes) = Stage::new(&setup, None).unwrap();
        assert_eq!(notes, Vec::<String>::new());
        let frame = stage.render(&moment(1.)).unwrap();
        assert_eq!(frame.pixels.dimensions(), (160, 100));
        for (x, expected) in [
            (20, [255, 128, 0, 255]),
            (60, [96, 64, 96, 255]),
            (100, [0, 64, 96, 255]),
            (150, [32, 64, 96, 255]), // the sky alone
        ] {
            let found = at(&frame, x, 50);
            assert!(close(found, expected), "x {x}: {found:?}, not {expected:?}");
        }
    }

    #[test]
    fn over_a_video_the_stage_is_see_through_where_nothing_is_drawn() {
        let Some(setup) = setup(
            json!({"sky": ["#204060"], "layers": [
                {"type": "shader", "area": [0, 0, 0.5, 1], "opacity": 0.5,
                 "shaderCode": "fn paint(uv: vec2f) -> vec4f { return vec4f(0.0, 0.5, 0.0, 1.0); }"}
            ]}),
            false,
        ) else {
            return;
        };
        let (mut stage, _) = Stage::new(&setup, None).unwrap();
        let frame = stage.render(&moment(1.)).unwrap();
        // Straight alpha: the color isn't darkened by how see-through it is.
        assert!(close(at(&frame, 40, 50), [0, 128, 0, 128]));
        assert_eq!(at(&frame, 120, 50)[3], 0);
    }

    #[test]
    fn a_layer_reads_what_is_under_it_and_params_reach_it() {
        let Some(setup) = setup(
            json!({"sky": ["#204060"], "layers": [
                {"type": "shader", "params": {"tint": "#800000", "half": 0.5},
                 "shaderCode": "fn paint(uv: vec2f) -> vec4f { return vec4f(params.tint + below(uv) * params.half, 1.0); }"}
            ]}),
            true,
        ) else {
            return;
        };
        let (mut stage, notes) = Stage::new(&setup, None).unwrap();
        assert_eq!(notes, Vec::<String>::new());
        let frame = stage.render(&moment(1.)).unwrap();
        assert!(
            close(at(&frame, 80, 50), [144, 32, 48, 255]),
            "{:?}",
            at(&frame, 80, 50)
        );
    }

    #[test]
    fn a_pinned_shader_that_never_changes_still_follows_the_picture() {
        let Some(setup) = setup(
            json!({"sky": ["#204060"], "layers": [
                {"type": "shader", "pinned": true, "area": [0, 0, 0.25, 1],
                 "shaderCode": "// @still\nfn paint(uv: vec2f) -> vec4f { return vec4f(1.0, 0.5, 0.0, 1.0); }"}
            ]}),
            true,
        ) else {
            return;
        };
        let (mut stage, notes) = Stage::new(&setup, None).unwrap();
        assert_eq!(notes, Vec::<String>::new());
        let mut seen = |picture| {
            let moment = Moment {
                picture: Some(picture),
                ..moment(1.)
            };
            let frame = stage.render(&moment).unwrap();
            close(at(&frame, 60, 50), [255, 128, 0, 255])
        };
        assert!(!seen([0., 0., 160., 100.]), "it ends at 40");
        assert!(seen([0., 0., 320., 200.]), "zoomed in, at 80");
    }

    #[test]
    fn a_loop_that_never_ends_is_cut_and_the_other_layers_still_draw() {
        let Some(setup) = setup(
            json!({"sky": ["#204060"], "layers": [
                {"type": "shader", "area": [0, 0, 0.5, 1],
                 "shaderCode": "fn paint(uv: vec2f) -> vec4f { var x = 0.0; loop { x += 1.0; if (x < 0.0) { break; } } return vec4f(0.0, 0.0, 0.0, 1.0); }"},
                {"type": "shader", "shaderCode": "fn paint(uv: vec2f) -> vec4f { return nope; }"},
                {"type": "shader", "area": [0.5, 0, 0.5, 1],
                 "shaderCode": "fn paint(uv: vec2f) -> vec4f { return vec4f(0.5, 0.5, 0.5, 1.0); }"}
            ]}),
            true,
        ) else {
            return;
        };
        let (mut stage, notes) = Stage::new(&setup, None).unwrap();
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(
            notes[0].starts_with("layers[1].shader: not drawn"),
            "{}",
            notes[0]
        );
        let started = Instant::now();
        let frame = stage.render(&moment(1.)).unwrap();
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(close(at(&frame, 120, 50), [128, 128, 128, 255]));
    }

    #[test]
    fn particles_move_with_time_and_a_still_moment_repeats() {
        let Some(setup) = setup(
            json!({"layers": [{"type": "particles", "count": 60, "size": 60, "speed": 200, "alpha": 1}]}),
            true,
        ) else {
            return;
        };
        let (mut stage, _) = Stage::new(&setup, None).unwrap();
        let mut draw = |t| stage.render(&moment(t)).unwrap().pixels;
        let (a, again, later) = (draw(3.), draw(3.), draw(3.5));
        assert_eq!(a, again, "a frame is only its moment");
        assert_ne!(a, later);
        // The theme's accent, as no colors were given.
        assert!(a.pixels().any(|p| p.0[2] > 200 && p.0[1] < 60));
    }

    #[test]
    fn a_large_window_is_drawn_within_the_pixel_limit_and_slow_frames_smaller() {
        let Some(setup) = setup(json!({"sky": ["#204060"], "post": {}}), true) else {
            return;
        };
        let (mut stage, _) = Stage::new(&setup, None).unwrap();
        let (w, h) = stage.pixels((3840., 2160.));
        assert!((w * h) as f32 <= MAX_PIXELS * 1.01, "{w} x {h}");
        assert_eq!(stage.pixels((1200., 800.)), (1200, 800));
        // A period's share, not a hiccup, makes it smaller; it never ends
        // up below the last scale.
        let period = Duration::from_millis(50);
        stage.cost = Duration::from_millis(6);
        stage.settle(period);
        assert_eq!(stage.scale, 0);
        for _ in 0..20 {
            stage.cost = Duration::from_millis(30);
            stage.settle(period);
        }
        assert_eq!(stage.scale, SCALES.len() - 1);
    }

    #[test]
    fn every_example_made_of_layers_draws_with_nothing_to_fix() {
        use crate::shared::themes::{Source, example_theme_texts, parse_pi_theme};
        if Gpu::shared().is_err() {
            return;
        }
        let mut seen = 0;
        for text in example_theme_texts() {
            let theme = parse_pi_theme(text, Source::App, None).unwrap();
            let backdrop = theme.background.as_ref().unwrap();
            let Some(setup) = backdrop.stage(&theme, true, 0.) else {
                continue;
            };
            let (mut stage, mut notes) = Stage::new(&setup, None).unwrap();
            // How fast the machine that runs this is says nothing of them.
            notes.retain(|note| !note.contains("far too heavy"));
            assert_eq!(notes, Vec::<String>::new(), "{}", theme.name);
            let frame = stage.render(&moment(20.)).unwrap();
            // Not one flat color: every one of them shows something.
            let first = *frame.pixels.get_pixel(0, 0);
            assert!(
                frame
                    .pixels
                    .pixels()
                    .any(|p| p.0[1].abs_diff(first.0[1]) > 24)
            );
            seen += 1;
        }
        assert!(seen >= 4, "{seen}");
    }

    /// A theme's effects must look the same whichever draws them: the GPU,
    /// or the CPU where there is none.
    #[test]
    fn effects_on_the_gpu_match_the_ones_on_the_cpu() {
        use base64::Engine as _;
        // Soft stripes both ways with a small warm lamp.
        let picture = image::RgbaImage::from_fn(160, 100, |x, y| {
            if x.abs_diff(80) <= 2 && y.abs_diff(50) <= 2 {
                return image::Rgba([255, 190, 90, 255]);
            }
            let wave = |n: u32, long: f32| (((n as f32 / long).sin() + 1.) * 45.) as u8;
            image::Rgba([20 + wave(y, 4.), 30 + wave(x, 5.), 40, 255])
        });
        let mut png = std::io::Cursor::new(Vec::new());
        picture.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let png = png.into_inner();
        let data = base64::engine::general_purpose::STANDARD.encode(&png);
        let region = json!([[0.25, 0.2], [0.75, 0.2], [0.75, 0.8], [0.25, 0.8]]);
        for effect in [
            json!({"type": "flow", "region": region, "direction": [0.6, 1], "strength": 0.12, "speed": 0.7}),
            json!({"type": "sway", "region": region, "strength": 0.02, "speed": 0.4, "scale": 6}),
            json!({"type": "light", "region": region, "strength": 1.2, "glow": 0.04, "flicker": 0.6}),
        ] {
            let Some(setup) = setup(
                json!({"image": format!("data:image/png;base64,{data}"), "effects": [effect], "layers": []}),
                true,
            ) else {
                return;
            };
            assert_eq!(setup.effects.len(), 1);
            let mut on_cpu = Effects::new(Picture::decode(&png, 0.).unwrap(), &setup.effects);
            let (mut stage, _) = Stage::new(&setup, None).unwrap();
            for t in [0.4, 3.3, 250.7] {
                let (width, height, expected) = on_cpu.moment(0, t).unwrap();
                let shown = Moment {
                    picture: Some([0., 0., SIZE.0, SIZE.1]),
                    ..moment(t)
                };
                let frame = stage.render(&shown).unwrap();
                let (mut off, mut most) = (0u32, 0u8);
                for y in 0..height {
                    for x in 0..width {
                        let i = ((y * width + x) * 4) as usize;
                        let found = at(&frame, 40 + x, 20 + y);
                        for (a, b) in found.iter().zip(&expected[i..i + 3]) {
                            off += u32::from(a.abs_diff(*b));
                            most = most.max(a.abs_diff(*b));
                        }
                    }
                }
                let mean = off as f32 / (width * height * 3) as f32;
                assert!(
                    mean < 1.5 && most < 24,
                    "{effect} at {t}: mean {mean}, most {most}"
                );
                // And it did something.
                let still = picture.enumerate_pixels().filter(|(x, y, p)| {
                    !close(at(&frame, *x, *y), p.0) && (40..120).contains(x) && (20..80).contains(y)
                });
                assert!(still.count() > 200, "{effect} at {t} changes nothing");
            }
        }
    }

    #[test]
    fn an_effects_cycles_stay_small_and_repeat_with_its_waves() {
        let mut effect = Effect {
            kind: EffectKind::Sway {
                scale: 1.,
                ratio: 1.,
            },
            region: Vec::new(),
            key: None,
            feather: 0.,
            speed: 0.3,
            strength: 1.,
        };
        // A day in, still as fine as in the first second.
        let now = cycles(&effect, 86_400.5);
        assert!((0. ..100.).contains(&now));
        let wave = |c: f64| {
            let angle = std::f64::consts::TAU * c;
            (angle.sin(), (angle * 1.3).cos(), (angle * 0.23).sin())
        };
        let (a, b) = (wave(86_400.5 * f64::from(0.3f32)), wave(f64::from(now)));
        for (a, b) in [(a.0, b.0), (a.1, b.1), (a.2, b.2)] {
            assert!((a - b).abs() < 1e-3, "{a} {b}");
        }
        effect.speed = 0.;
        assert_eq!(cycles(&effect, 5.), 0.);
    }
}
