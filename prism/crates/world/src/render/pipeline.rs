//! A single pass description for immediate and first-use compilation.
use super::*;
use std::sync::{Arc, Weak};

// Format before writing so concurrent native diagnostics cannot split a row.
pub(super) fn trace(row: String) {
    use std::io::Write;
    let _ = std::io::stderr().write_all(row.as_bytes());
}

pub(super) enum Pipeline {
    Ready(RenderPipeline),
    Deferred(Arc<Deferred>),
}

impl Pipeline {
    fn share(&self) -> Self {
        match self {
            Self::Ready(pipeline) => Self::Ready(pipeline.clone()),
            Self::Deferred(job) => Self::Deferred(job.clone()),
        }
    }
}

pub(super) struct Deferred {
    device: Device,
    recipe: Recipe,
    layout: PipelineLayout,
    lighting: BindGroupLayout,
    compiled: std::sync::OnceLock<RenderPipeline>,
    trace: bool,
}

impl Deferred {
    fn get(&self, source: &'static str) -> &RenderPipeline {
        // Already resident draws do not sample the clock or format a trace.
        if let Some(pipeline) = self.compiled.get() {
            return pipeline;
        }
        let start = self.trace.then(std::time::Instant::now);
        let mut built = false;
        let pipeline = self.compiled.get_or_init(|| {
            built = true;
            self.recipe
                .compile(&self.device, Some(&self.layout), &[], false)
                .0
        });
        if let Some(start) = start {
            trace(format!(
                "Prism effect vs={} fs={} source={source} built={built} elapsed_us={} thread={}\n",
                self.recipe.vs,
                self.recipe.fs.unwrap_or("none"),
                start.elapsed().as_micros(),
                std::thread::current().name().unwrap_or("unnamed")
            ));
        }
        pipeline
    }
}

impl std::ops::Deref for Pipeline {
    type Target = RenderPipeline;

    fn deref(&self) -> &RenderPipeline {
        match self {
            Self::Ready(pipeline) => pipeline,
            Self::Deferred(job) => job.get("draw"),
        }
    }
}

/// Select the passes needed by a future scene. Reflected glass is
/// separate so a dry scene never schedules its water passes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Water,
    Glass,
    ReflectedGlass,
    Facing,
    Guide,
    Study,
}

/// One device-local compilation. Queued work does not keep a renderer
/// alive. Dropping a ticket leaves synchronous first use available.
pub struct PipelineWarmup(Weak<Deferred>);

impl PipelineWarmup {
    /// May block. Returns false if the owner retired before this call.
    /// Concurrent callers and a first draw share the same compilation.
    pub fn prepare(self) -> bool {
        let Some(job) = self.0.upgrade() else {
            return false;
        };
        job.get("warmup");
        true
    }
}

impl Renderer {
    /// Snapshot outstanding work for a host-owned queue. No compilation,
    /// allocation or thread creation happens while enumerating tickets.
    pub fn pending_pipelines(&self, effect: Effect) -> impl Iterator<Item = PipelineWarmup> {
        let passes = match effect {
            Effect::Water => [Some(&self.mirror), Some(&self.bed)],
            Effect::Glass => self.panes.each_ref().map(Some),
            Effect::ReflectedGlass => self.reflected_panes.each_ref().map(Some),
            Effect::Facing => [Some(&self.facing), None],
            Effect::Guide => [Some(&self.guide), None],
            Effect::Study => [Some(&self.study), None],
        };
        passes
            .map(|pass| match &pass?.pipeline {
                Pipeline::Deferred(job) if job.compiled.get().is_none() => {
                    Some(PipelineWarmup(Arc::downgrade(job)))
                }
                _ => None,
            })
            .into_iter()
            .flatten()
    }
}

struct Recipe {
    vs: &'static str,
    fs: Option<&'static str>,
    geometry: bool,
    samples: u32,
    output: TextureFormat,
    vertex: ShaderModule,
    fragment: Option<ShaderModule>,
    /// Names this pass's HLSL and DXIL, see [`super::dxil`].
    key: String,
}

impl Recipe {
    fn compile(
        &self,
        device: &Device,
        layout: Option<&PipelineLayout>,
        entries: &[BindGroupEntry],
        paired: bool,
    ) -> (RenderPipeline, Option<RenderPipeline>) {
        let Self {
            vs,
            fs,
            geometry,
            samples,
            output,
            ..
        } = *self;
        let dx = dxil::mode(device);
        // Precompiled code needs the layout it was generated against.
        let explicit;
        let layout = match (layout, dx) {
            (None, dxil::Mode::Capture | dxil::Mode::Load(_)) => {
                explicit = depth::shared_layout(device, Some(vs), entries, fs).1;
                Some(&explicit)
            }
            (layout, _) => layout,
        };
        let loaded = match dx {
            dxil::Mode::Load(set) => (|| {
                let v = set.load(device, &self.key, vs, "Vertex")?;
                let f = match fs {
                    Some(e) => Some(set.load(device, &self.key, e, "Fragment")?),
                    None => None,
                };
                let far = match (paired, fs) {
                    (true, Some("sky")) => {
                        Some(set.load(device, &self.key, "screenFar", "Vertex")?)
                    }
                    _ => None,
                };
                Some((v, f, far))
            })(),
            _ => None,
        };
        let sheets = [Some(VertexBufferLayout {
            array_stride: size_of::<crate::Sheet>() as u64,
            step_mode: VertexStepMode::Instance,
            attributes: &vertex_attr_array![0=>Float32x4,1=>Float32x4,2=>Float32x4,3=>Float32x4],
        })];
        let parcels = [Some(VertexBufferLayout {
            array_stride: size_of::<crate::Spray>() as u64,
            step_mode: VertexStepMode::Instance,
            attributes: &vertex_attr_array![0=>Float32x4,1=>Float32x4],
        })];
        let layouts = [
            Some(VertexBufferLayout {
                array_stride: size_of::<Vertex>() as u64,
                step_mode: VertexStepMode::Vertex,
                attributes: &vertex_attr_array![0=>Float32x4,1=>Float32x4,2=>Float32x4],
            }),
            Some(VertexBufferLayout {
                array_stride: parts::STRIDE,
                step_mode: VertexStepMode::Instance,
                attributes: &vertex_attr_array![3=>Float32x4,4=>Float32x3,5=>Float32x3,6=>Float32x3],
            }),
        ];
        let mut target: ColorTargetState = output.into();
        if matches!(fs, Some("reveal" | "revealCel")) {
            target.blend = Some(BlendState::ALPHA_BLENDING);
        }
        // Mirror alpha is coverage. The water shader fills the
        // unoccluded fraction with its own ripple-dependent sky.
        if matches!(fs, Some("innerReflection" | "outerReflection")) {
            target.blend = Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING);
        }
        if matches!(fs, Some("innerPane" | "outerPane")) {
            // Alpha stores scenery motion in the HDR image. Keep the
            // glass sharp and blend only the transmitted RGB.
            target.blend = Some(BlendState {
                color: BlendState::PREMULTIPLIED_ALPHA_BLENDING.color,
                alpha: BlendComponent {
                    src_factor: BlendFactor::Zero,
                    dst_factor: BlendFactor::Zero,
                    operation: BlendOperation::Add,
                },
            });
        }
        let sheet = fs == Some("scatterSheet");
        let spray = sheet || fs == Some("scatterSpray");
        if spray {
            let mut blend = BlendState::PREMULTIPLIED_ALPHA_BLENDING;
            if matches!(vs, "sheetView" | "sprayView") {
                // Keep the underlying road shutter metadata.
                blend.alpha = BlendComponent {
                    src_factor: BlendFactor::Zero,
                    dst_factor: BlendFactor::One,
                    operation: BlendOperation::Add,
                };
            }
            target.blend = Some(blend);
        }
        let targets = [Some(target)];
        let build = |shader: &ShaderModule, fragment: &ShaderModule, far: Option<&ShaderModule>| {
            depth::pipelines(
                device,
                &RenderPipelineDescriptor {
                    label: Some(vs),
                    layout,
                    vertex: VertexState {
                        module: shader,
                        entry_point: Some(vs),
                        buffers: if sheet {
                            &sheets
                        } else if spray {
                            &parcels
                        } else if geometry {
                            &layouts
                        } else {
                            &[]
                        },
                        compilation_options: Default::default(),
                    },
                    primitive: Default::default(),
                    depth_stencil: (geometry || matches!(fs, Some("sky" | "study"))).then_some(
                        DepthStencilState {
                            format: DEPTH,
                            depth_write_enabled: Some(!spray && (geometry || fs == Some("study"))),
                            depth_compare: Some(CompareFunction::LessEqual),
                            stencil: Default::default(),
                            bias: if fs.is_none() {
                                DepthBiasState {
                                    constant: 2,
                                    slope_scale: 1.4,
                                    clamp: 0.,
                                }
                            } else {
                                Default::default()
                            },
                        },
                    ),
                    multisample: MultisampleState {
                        count: samples,
                        ..Default::default()
                    },
                    fragment: fs.map(|name| FragmentState {
                        module: fragment,
                        entry_point: Some(name),
                        targets: &targets,
                        compilation_options: Default::default(),
                    }),
                    multiview_mask: None,
                    cache: None,
                },
                entries,
                paired,
                far,
            )
        };
        let wgsl = || {
            build(
                &self.vertex,
                self.fragment.as_ref().unwrap_or(&self.vertex),
                None,
            )
        };
        match (dx, &loaded) {
            (dxil::Mode::Capture, _) => dxil::capturing(&self.key, wgsl),
            (dxil::Mode::Load(set), Some((v, f, far))) => {
                // The device may refuse the DXIL: an adapter without shader
                // model 6.0, or a file that does not match after all.
                let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
                let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
                let out = build(v, f.as_ref().unwrap_or(v), far.as_ref());
                let refused = dxil::popped(internal).or(dxil::popped(validation));
                match refused {
                    None => {
                        set.loaded();
                        out
                    }
                    Some(error) => {
                        set.compiled(&self.key, &format!("the device refused its DXIL: {error}"));
                        wgsl()
                    }
                }
            }
            (dxil::Mode::Load(set), None) => {
                set.compiled(&self.key, "no DXIL in the set");
                wgsl()
            }
            (dxil::Mode::Off, _) => wgsl(),
        }
    }
}

pub(super) type Entry = (&'static str, Option<&'static str>);

pub(super) struct Program {
    pipeline: Pipeline,
    reverse: Option<RenderPipeline>,
    layout: BindGroupLayout,
}

pub(super) type Programs = std::collections::HashMap<Entry, Program>;

impl Renderer {
    /// Create independent worlds on this device with the same output format,
    /// depth convention and shader variants. Only startup pipelines and their
    /// layouts cross the boundary. Every call allocates fresh bindings, maps,
    /// geometry and lens targets. Optional layers remain host-owned.
    pub fn companion_builder(&self) -> (TextureFormat, impl Fn() -> Self + 'static) {
        let device = self.device.clone();
        let format = self.output_format;
        let rigid = self.rigid.is_some();
        let startup = RendererStartup {
            options: RendererOptions {
                depth: self.depth,
                cel: self.finish.entry.1 == Some("finishCel"),
                ..Default::default()
            },
            ..Default::default()
        };
        let passes = [
            &self.surface,
            &self.reveal,
            &self.finish,
            &self.shadow,
            &self.guide,
            &self.facing,
            &self.mirror,
            &self.bed,
            &self.study,
            &self.sky,
            #[cfg(feature = "lakeside-shaders")]
            &self.dry,
            #[cfg(feature = "lakeside-shaders")]
            &self.lake_surface,
            #[cfg(feature = "opaque-terrain")]
            &self.terrain,
        ]
        .into_iter()
        .chain(self.rigid.as_deref())
        .chain(&self.panes)
        .chain(&self.reflected_panes);
        #[cfg(feature = "water")]
        let passes = passes
            .chain(&self.fluid_passes.sheet_passes)
            .chain(&self.fluid_passes.mist);
        let programs = passes
            .map(|pass| {
                let layout = match &pass.pipeline {
                    Pipeline::Ready(pipeline) => pipeline.get_bind_group_layout(0),
                    Pipeline::Deferred(job) => job.lighting.clone(),
                };
                (
                    pass.entry,
                    Program {
                        pipeline: pass.pipeline.share(),
                        reverse: pass.reverse.clone(),
                        layout,
                    },
                )
            })
            .collect();
        (format, move || {
            Self::build_passes(&device, format, startup, None, rigid, Some(&programs))
        })
    }
}

pub(super) struct Factory<'a> {
    pub shadow_layouts: &'a mut Vec<(BindGroupLayout, usize)>,
    pub device: &'a Device,
    pub shared: Option<&'a Programs>,
    pub world: Option<&'a ShaderModule>,
    pub world_source: &'static str,
    pub guide: Option<&'a ShaderModule>,
    pub guide_source: &'static str,
    #[cfg(feature = "water")]
    pub spray: Option<&'a ShaderModule>,
    #[cfg(feature = "water")]
    pub spray_source: &'static str,
    pub depth: depth::Policy,
    pub defer: bool,
    pub trace: bool,
}

impl Factory<'_> {
    pub fn make(
        &mut self,
        vs: &'static str,
        fs: Option<&'static str>,
        geometry: bool,
        entries: &[BindGroupEntry],
        samples: u32,
        output: TextureFormat,
    ) -> Pass {
        let start = self.trace.then(std::time::Instant::now);
        let device = self.device;
        if let Some(programs) = self.shared {
            let program = &programs[&(vs, fs)];
            return self.bind(
                (vs, fs),
                entries,
                program.pipeline.share(),
                program.reverse.clone(),
                program.layout.clone(),
            );
        }
        let (shader, source) = (self.world.unwrap(), self.world_source);
        #[cfg(feature = "water")]
        let (shader, source) = if matches!(fs, Some("scatterSheet" | "scatterSpray")) {
            (self.spray.unwrap(), self.spray_source)
        } else {
            (shader, source)
        };
        let guide = (fs == Some("guide")).then_some(self.guide_source);
        let bindings: Vec<u32> = entries.iter().map(|e| e.binding).collect();
        let key = dxil::key(
            &[Some(source), guide]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>(),
            vs,
            fs,
            &bindings,
        );
        let recipe = Recipe {
            vs,
            fs,
            geometry,
            samples,
            output,
            vertex: shader.clone(),
            fragment: (fs == Some("guide")).then(|| self.guide.unwrap().clone()),
            key,
        };
        let paired = self.depth != depth::Policy::Forward
            && fs.is_some()
            && vs != "projectFacing"
            && (geometry || fs == Some("sky"));
        // Only single-group passes can be deferred. The live lighting tables
        // are built now and may be rebound before the first draw.
        let (pipeline, reverse, layout) = if self.defer
            && !paired
            && matches!(
                fs,
                Some(
                    "mirrored"
                        | "submerged"
                        | "innerPane"
                        | "outerPane"
                        | "innerReflection"
                        | "outerReflection"
                        | "captureFacing"
                        | "guide"
                        | "study"
                )
            ) {
            let (lighting, layout) = depth::shared_layout(device, Some(vs), entries, fs);
            let job = Deferred {
                device: device.clone(),
                recipe,
                layout,
                lighting: lighting.clone(),
                compiled: Default::default(),
                trace: self.trace,
            };
            (Pipeline::Deferred(Arc::new(job)), None, lighting)
        } else {
            let (pipeline, reverse) = recipe.compile(device, None, entries, paired);
            let layout = pipeline.get_bind_group_layout(0);
            (Pipeline::Ready(pipeline), reverse, layout)
        };
        if let Some(start) = start {
            trace(format!(
                "Prism pass vs={vs} fs={} deferred={} build_us={} thread={}\n",
                fs.unwrap_or("none"),
                matches!(pipeline, Pipeline::Deferred(_)),
                start.elapsed().as_micros(),
                std::thread::current().name().unwrap_or("unnamed")
            ));
        }
        self.bind((vs, fs), entries, pipeline, reverse, layout)
    }

    fn bind(
        &mut self,
        entry: Entry,
        entries: &[BindGroupEntry],
        pipeline: Pipeline,
        reverse: Option<RenderPipeline>,
        layout: BindGroupLayout,
    ) -> Pass {
        let group = self.device.create_bind_group(&BindGroupDescriptor {
            label: Some(entry.0),
            layout: &layout,
            entries,
        });
        // Every pass uses a prefix of bindings(), where slot 1 is the sun map.
        let shadow_group = (entries.len() > 1).then(|| {
            self.shadow_layouts.push((layout, entries.len()));
            self.shadow_layouts.len() - 1
        });
        Pass {
            entry,
            reverse,
            pipeline,
            group,
            shadow_group,
        }
    }
}

#[test]
#[ignore = "requires Metal"]
fn first_use_with_updated_lighting() -> Result<(), Box<dyn std::error::Error>> {
    let adapter = crate::block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )?;
    let (device, _) = crate::block_on(adapter.request_device(&Default::default()))?;
    let mut renderer = RendererStartup {
        trace: true,
        options: RendererOptions {
            defer_effects: true,
            ..Default::default()
        },
        ..Default::default()
    }
    .build(&device, TextureFormat::Rgba8UnormSrgb);
    renderer.refresh_sampling(&device);
    for pass in [
        &renderer.guide,
        &renderer.study,
        &renderer.facing,
        &renderer.mirror,
        &renderer.bed,
    ]
    .into_iter()
    .chain(&renderer.panes)
    .chain(&renderer.reflected_panes)
    {
        let Pipeline::Deferred(job) = &pass.pipeline else {
            panic!("unexpected eager compilation")
        };
        assert!(job.compiled.get().is_none());
        let pipeline = pass.lens(false);
        assert!(std::ptr::eq(pipeline, pass.lens(false)));
        assert!(job.compiled.get().is_some());
    }
    Ok(())
}

#[test]
#[ignore = "requires Metal"]
fn queued_work_follows_renderer_lifetime() -> Result<(), Box<dyn std::error::Error>> {
    let adapter = crate::block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )?;
    let (device, _) = crate::block_on(adapter.request_device(&Default::default()))?;
    let mut renderer = RendererStartup {
        trace: true,
        options: RendererOptions {
            defer_effects: true,
            ..Default::default()
        },
        ..Default::default()
    }
    .build(&device, TextureFormat::Rgba8UnormSrgb);
    let tickets: Vec<_> = renderer.pending_pipelines(Effect::Glass).collect();
    assert_eq!(tickets.len(), 2);
    let duplicate = renderer.pending_pipelines(Effect::Glass).next().unwrap();
    let worker = std::thread::spawn(move || tickets.into_iter().all(PipelineWarmup::prepare));
    renderer.refresh_sampling(&device);
    assert!(duplicate.prepare());
    assert!(worker.join().unwrap());
    assert_eq!(renderer.pending_pipelines(Effect::Glass).count(), 0);
    assert_eq!(
        renderer.pending_pipelines(Effect::ReflectedGlass).count(),
        2
    );
    let retired = renderer.pending_pipelines(Effect::Water).next().unwrap();
    drop(renderer);
    assert!(!retired.prepare());
    Ok(())
}

#[test]
#[ignore = "requires Metal"]
fn companions_share_compilation_and_own_their_targets() -> Result<(), Box<dyn std::error::Error>> {
    let adapter = crate::block_on(
        Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&Default::default()),
    )?;
    let (device, _) = crate::block_on(adapter.request_device(&Default::default()))?;
    let host = RendererStartup {
        options: RendererOptions {
            defer_effects: true,
            cel: true,
            ..Default::default()
        },
        ..Default::default()
    }
    .build_with_rigid_surface(&device, TextureFormat::Bgra8UnormSrgb);
    let (format, build) = host.companion_builder();
    assert_eq!(format, TextureFormat::Bgra8UnormSrgb);
    let child = build();
    assert_eq!(host.finish.lens(false), child.finish.lens(false));
    assert_ne!(host.frame, child.frame);
    assert_ne!(host.map, child.map);
    assert_ne!(host.surface.group, child.surface.group);
    assert_eq!(host.pending_pipelines(Effect::Glass).count(), 2);
    assert!(child
        .pending_pipelines(Effect::Glass)
        .all(PipelineWarmup::prepare));
    assert_eq!(host.pending_pipelines(Effect::Glass).count(), 0);
    drop(host);
    let next = build();
    assert_eq!(next.pending_pipelines(Effect::Glass).count(), 0);
    assert_ne!(child.views.image.lit, next.views.image.lit);
    Ok(())
}
