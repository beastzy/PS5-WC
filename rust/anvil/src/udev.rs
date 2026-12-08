use std::{
    collections::hash_map::HashMap,
    io,
    ops::Not,
    path::Path,
    sync::{atomic::Ordering, Mutex, Once},
    time::{Duration, Instant},
};

use crate::{
    drawing::*,
    render::*,
    shell::WindowElement,
    state::{take_presentation_feedback, update_primary_scanout_output, AnvilState, Backend},
};
use crate::{
    shell::WindowRenderElement,
    state::{DndIcon, SurfaceDmabufFeedback},
};
#[cfg(feature = "egl")]
use smithay::backend::renderer::ImportEgl;
#[cfg(feature = "debug")]
use smithay::backend::renderer::{multigpu::MultiTexture, ImportMem};
use smithay::{
    backend::{
        allocator::{
            dmabuf::Dmabuf,
            format::{get_transparent, FormatSet},
            gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
            Buffer, Format, Fourcc, Modifier,
        },
        drm::{
            compositor::{DrmCompositor, FrameFlags, PrimaryPlaneElement},
            exporter::gbm::GbmFramebufferExporter,
            output::{DrmOutput, DrmOutputManager, DrmOutputRenderElements},
            CreateDrmNodeError, DrmAccessError, DrmDevice, DrmDeviceFd, DrmError, DrmEvent, DrmEventMetadata,
            DrmEventTime, DrmNode, DrmSurface, GbmBufferedSurface, NodeType,
        },
        egl::{self, context::ContextPriority, EGLDevice, EGLDisplay},
        input::InputEvent,
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        renderer::{
            damage::Error as OutputDamageTrackerError,
            element::{memory::MemoryRenderBuffer, AsRenderElements, RenderElementStates},
            gles::GlesRenderer,
            multigpu::{gbm::GbmGlesBackend, GpuManager, MultiRenderer},
            sync::Interrupted,
            DebugFlags, ImportDma, ImportMemWl,
        },
        session::{
            libseat::{self, LibSeatSession},
            Event as SessionEvent, Session,
        },
        udev::{all_gpus, primary_gpu, UdevBackend, UdevEvent},
        SwapBuffersError,
    },
    delegate_dmabuf, delegate_drm_lease,
    desktop::{
        space::{Space, SurfaceTree},
        utils::OutputPresentationFeedback,
    },
    input::{
        keyboard::LedState,
        pointer::{CursorImageAttributes, CursorImageStatus},
    },
    output::{Mode as WlMode, Output, PhysicalProperties},
    reexports::{
        calloop::{
            timer::{TimeoutAction, Timer},
            EventLoop, LoopHandle, RegistrationToken,
        },
        drm::{
            control::{connector, crtc, Device, ModeTypeFlags},
            Device as _,
        },
        input::{DeviceCapability, Libinput},
        rustix::fs::OFlags,
        wayland_protocols::wp::{
            linux_dmabuf::zv1::server::zwp_linux_dmabuf_feedback_v1,
            presentation_time::server::wp_presentation_feedback,
        },
        wayland_server::{backend::GlobalId, protocol::wl_surface, Display, DisplayHandle},
    },
    utils::{DeviceFd, IsAlive, Logical, Monotonic, Point, Scale, Time, Transform},
    wayland::{
        compositor,
        dmabuf::{DmabufFeedbackBuilder, DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier},
        drm_lease::{
            DrmLease, DrmLeaseBuilder, DrmLeaseHandler, DrmLeaseRequest, DrmLeaseState, LeaseRejected,
        },
        drm_syncobj::{supports_syncobj_eventfd, DrmSyncobjHandler, DrmSyncobjState},
        presentation::Refresh,
    },
};
use smithay_drm_extras::{
    display_info,
    drm_scanner::{DrmScanEvent, DrmScanner},
};
use tracing::{debug, error, info, trace, warn};

// we cannot simply pick the first supported format of the intersection of *all* formats, because:
// - we do not want something like Abgr4444, which looses color information, if something better is available
// - some formats might perform terribly
// - we might need some work-arounds, if one supports modifiers, but the other does not
//
// So lets just pick `ARGB2101010` (10-bit) or `ARGB8888` (8-bit) for now, they are widely supported.
const SUPPORTED_FORMATS: &[Fourcc] = &[
    Fourcc::Abgr2101010,
    Fourcc::Argb2101010,
    Fourcc::Abgr8888,
    Fourcc::Argb8888,
];
const SUPPORTED_FORMATS_8BIT_ONLY: &[Fourcc] = &[Fourcc::Abgr8888, Fourcc::Argb8888];

type UdevRenderer<'a> = MultiRenderer<
    'a,
    'a,
    GbmGlesBackend<GlesRenderer, DrmDeviceFd>,
    GbmGlesBackend<GlesRenderer, DrmDeviceFd>,
>;

#[derive(Clone, Copy, Debug, PartialEq)]
struct UdevOutputId {
    device_id: DrmNode,
    crtc: crtc::Handle,
}

pub struct UdevData {
    pub session: LibSeatSession,
    starting: bool,
    login_started: Option<Time<Monotonic>>,
    dh: DisplayHandle,
    dmabuf_state: Option<(DmabufState, DmabufGlobal)>,
    syncobj_state: Option<DrmSyncobjState>,
    primary_gpu: DrmNode,
    gpus: GpuManager<GbmGlesBackend<GlesRenderer, DrmDeviceFd>>,
    backends: HashMap<DrmNode, BackendData>,
    pointer_images: Vec<(xcursor::parser::Image, MemoryRenderBuffer)>,
    pointer_element: PointerElement,
    #[cfg(feature = "debug")]
    fps_texture: Option<MultiTexture>,
    pointer_image: crate::cursor::Cursor,
    debug_flags: DebugFlags,
    keyboards: Vec<smithay::reexports::input::Device>,
}

impl UdevData {
    pub fn set_debug_flags(&mut self, flags: DebugFlags) {
        if self.debug_flags != flags {
            self.debug_flags = flags;

            for (_, backend) in self.backends.iter_mut() {
                for (_, surface) in backend.surfaces.iter_mut() {
                    surface.drm_output.set_debug_flags(flags);
                }
            }
        }
    }

    pub fn debug_flags(&self) -> DebugFlags {
        self.debug_flags
    }
}

impl DmabufHandler for AnvilState<UdevData> {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.backend_data.dmabuf_state.as_mut().unwrap().0
    }

    fn dmabuf_imported(&mut self, _global: &DmabufGlobal, dmabuf: Dmabuf, notifier: ImportNotifier) {
        if self
            .backend_data
            .gpus
            .single_renderer(&self.backend_data.primary_gpu)
            .and_then(|mut renderer| renderer.import_dmabuf(&dmabuf, None))
            .is_ok()
        {
            dmabuf.set_node(self.backend_data.primary_gpu);
            let _ = notifier.successful::<AnvilState<UdevData>>();
        } else {
            notifier.failed();
        }
    }
}
delegate_dmabuf!(AnvilState<UdevData>);

impl Backend for UdevData {
    const HAS_RELATIVE_MOTION: bool = true;
    const HAS_GESTURES: bool = true;

    fn seat_name(&self) -> String {
        self.session.seat()
    }

    fn reset_buffers(&mut self, output: &Output) {
        if let Some(id) = output.user_data().get::<UdevOutputId>() {
            if let Some(gpu) = self.backends.get_mut(&id.device_id) {
                if let Some(surface) = gpu.surfaces.get_mut(&id.crtc) {
                    surface.drm_output.reset_buffers();
                }
            }
        }
    }

    fn set_output_mode(&mut self, output: &Output, mode: WlMode) -> Result<(), String> {
        let id = output
            .user_data()
            .get::<UdevOutputId>()
            .ok_or("Missing native output")?;
        let surface = self
            .backends
            .get_mut(&id.device_id)
            .and_then(|gpu| gpu.surfaces.get_mut(&id.crtc))
            .ok_or("Display disconnected")?;
        let native = surface
            .modes
            .iter()
            .find(|native| WlMode::from(**native) == mode)
            .copied()
            .ok_or("Mode unavailable")?;
        surface
            .drm_output
            .with_compositor(|compositor| compositor.use_mode(native))
            .map_err(|error| format!("Could not change mode: {error:?}"))?;
        surface.drm_output.reset_buffers();
        surface.last_presentation_time = None;
        Ok(())
    }

    fn output_vrr(&self, output: &Output) -> Option<bool> {
        let id = output.user_data().get::<UdevOutputId>()?;
        let surface = self.backends.get(&id.device_id)?.surfaces.get(&id.crtc)?;
        surface.drm_output.with_compositor(|compositor| {
            use smithay::backend::drm::VrrSupport;
            let supported = compositor
                .current_connectors()
                .into_iter()
                .any(|connector| {
                    compositor
                        .vrr_supported(connector)
                        .is_ok_and(|support| support != VrrSupport::NotSupported)
                });
            supported.then(|| compositor.vrr_enabled())
        })
    }

    fn set_output_vrr(&mut self, output: &Output, enabled: bool) -> Result<(), String> {
        if self.output_vrr(output).is_none() {
            return Err("The output does not support variable refresh rate.".into());
        }
        let id = output
            .user_data()
            .get::<UdevOutputId>()
            .ok_or("Missing native output")?;
        let surface = self
            .backends
            .get_mut(&id.device_id)
            .and_then(|gpu| gpu.surfaces.get_mut(&id.crtc))
            .ok_or("Display disconnected")?;
        surface
            .drm_output
            .with_compositor(|compositor| compositor.use_vrr(enabled))
            .map_err(|error| format!("Could not set VRR: {error:?}"))
    }

    fn game_preset(&mut self, output: &Output, preset: u8, default_vrr: bool) {
        let enabled = match preset {
            1 => true,
            2 => false,
            _ => default_vrr,
        };
        let _ = self.set_output_vrr(output, enabled);
        if let Some(id) = output.user_data().get::<UdevOutputId>() {
            if let Some(surface) = self
                .backends
                .get_mut(&id.device_id)
                .and_then(|gpu| gpu.surfaces.get_mut(&id.crtc))
            {
                let disable =
                    preset == 2 || std::env::var_os("ANVIL_DISABLE_DIRECT_SCANOUT").is_some();
                if surface.disable_direct_scanout != disable {
                    surface.disable_direct_scanout = disable;
                    surface.drm_output.reset_buffers();
                }
            }
        }
    }

    fn early_import(&mut self, surface: &wl_surface::WlSurface) {
        if let Err(err) = self.gpus.early_import(self.primary_gpu, surface) {
            warn!("Early buffer import failed: {}", err);
        }
    }

    fn update_led_state(&mut self, led_state: LedState) {
        for keyboard in self.keyboards.iter_mut() {
            keyboard.led_update(led_state.into());
        }
    }
}

pub fn run_udev() -> Result<(), String> {
    let login_started = std::env::var_os("PS5_WC_SKIP_WELCOME")
        .map(|_| smithay::utils::Clock::<Monotonic>::new().now());
    let mut event_loop = EventLoop::try_new().map_err(|err| format!("Could not create the event loop: {err}"))?;
    let display = Display::new().map_err(|err| format!("Could not create the Wayland display: {err}"))?;
    let mut display_handle = display.handle();

    let (session, notifier) =
        LibSeatSession::new().map_err(|err| format!("Could not initialize the login seat: {err}"))?;
    let primary_gpu = if let Ok(path) = std::env::var("ANVIL_DRM_DEVICE") {
        DrmNode::from_path(&path).map_err(|err| format!("Invalid DRM device {path}: {err}"))?
    } else {
        primary_gpu(session.seat())
            .map_err(|err| format!("Could not find the primary DRM device: {err}"))?
            .and_then(|path| DrmNode::from_path(path).ok())
            .or_else(|| {
                all_gpus(session.seat())
                    .ok()?
                    .into_iter()
                    .find_map(|path| DrmNode::from_path(path).ok())
            })
            .map(|node| node.node_with_type(NodeType::Render).and_then(Result::ok).unwrap_or(node))
            .ok_or("No DRM graphics device on the login seat. Check the VM's virtual graphics adapter.")?
    };
    info!("Using {} as primary gpu.", primary_gpu);

    let gpus = GpuManager::new(GbmGlesBackend::with_context_priority(ContextPriority::High))
        .map_err(|err| format!("Could not initialize the graphics backend: {err}"))?;

    let data = UdevData {
        dh: display_handle.clone(),
        starting: true,
        login_started,
        dmabuf_state: None,
        syncobj_state: None,
        session,
        primary_gpu,
        gpus,
        backends: HashMap::new(),
        pointer_image: crate::cursor::Cursor::load(),
        pointer_images: Vec::new(),
        pointer_element: PointerElement::default(),
        #[cfg(feature = "debug")]
        fps_texture: None,
        debug_flags: DebugFlags::empty(),
        keyboards: Vec::new(),
    };
    let greeter_handoff = login_started.is_some();
    let home = if greeter_handoff {
        crate::home::Home::new_before_catalog()
    } else {
        crate::home::Home::new()
    };
    let mut state = AnvilState::init_with_home(display, event_loop.handle(), data, true, home);
    state.controller_active = state.backend_data.session.is_active();

    /*
     * Initialize the udev backend
     */
    let udev_backend = UdevBackend::new(&state.seat_name)
        .map_err(|err| format!("Could not initialize DRM device discovery: {err}"))?;

    // We try to initialize the primary node before others to make sure
    // any display only node can fall back to the primary node for rendering
    let primary_node = primary_gpu
        .node_with_type(NodeType::Primary)
        .and_then(|node| node.ok());
    let primary_device = udev_backend.device_list().find(|(device_id, _)| {
        primary_node
            .map(|primary_node| *device_id == primary_node.dev_id())
            .unwrap_or(false)
            || *device_id == primary_gpu.dev_id()
    });

    if let Some((device_id, path)) = primary_device {
        let node = DrmNode::from_dev_id(device_id)
            .map_err(|err| format!("Could not open DRM node {device_id}: {err}"))?;
        state.device_added(node, path)
            .map_err(|err| format!("Could not initialize graphics on {}: {err}", path.display()))?;
        // The display GPU can paint before probing a sleeping discrete GPU.
        state.render_outputs(node);
    }

    let primary_device_id = primary_device.map(|(device_id, _)| device_id);
    for (device_id, path) in udev_backend.device_list() {
        if Some(device_id) == primary_device_id {
            continue;
        }

        match DrmNode::from_dev_id(device_id).map_err(DeviceAddError::DrmNode).and_then(|node| {
            state.device_added(node, path)?;
            Ok(node)
        }) {
            Ok(node) => state.render_outputs(node),
            Err(err) => error!("Skipping device {device_id}: {err}"),
        }
    }
    state.backend_data.starting = false;
    if greeter_handoff {
        state.home.load_catalog();
    }

    /*
     * Initialize libinput backend
     */
    let mut libinput_context = Libinput::new_with_udev::<LibinputSessionInterface<LibSeatSession>>(
        state.backend_data.session.clone().into(),
    );
    libinput_context.udev_assign_seat(&state.seat_name)
        .map_err(|_| format!("Could not attach input to seat {}", state.seat_name))?;
    let libinput_backend = LibinputInputBackend::new(libinput_context.clone());

    /*
     * Bind all our objects that get driven by the event loop
     */
    event_loop
        .handle()
        .insert_source(libinput_backend, move |mut event, _, data| {
            let dh = data.backend_data.dh.clone();
            if let InputEvent::DeviceAdded { device } = &mut event {
                // libinput reports a nonzero tap finger count for tappable touchpads.
                if device.config_tap_finger_count() > 0 {
                    if let Err(error) = device.config_tap_set_enabled(true) {
                        warn!(device = device.name(), ?error, "Could not enable touchpad tapping");
                    }
                    if device.config_scroll_has_natural_scroll() {
                        if let Err(error) = device.config_scroll_set_natural_scroll_enabled(true) {
                            warn!(device = device.name(), ?error, "Could not reverse touchpad scrolling");
                        }
                    }
                }
                if device.has_capability(DeviceCapability::Keyboard) {
                    if let Some(led_state) = data.seat.get_keyboard().map(|keyboard| keyboard.led_state()) {
                        device.led_update(led_state.into());
                    }
                    data.backend_data.keyboards.push(device.clone());
                }
            } else if let InputEvent::DeviceRemoved { ref device } = event {
                if device.has_capability(DeviceCapability::Keyboard) {
                    data.backend_data.keyboards.retain(|item| item != device);
                }
            }

            if let InputEvent::Keyboard { event: key } = &event {
                use smithay::reexports::input::event::{keyboard::KeyboardEventTrait, EventTrait};
                // The controller worker handles these physical keys, including
                // Print Screen reported a second time by a gamepad companion.
                if data.controller_capture_keys.get(key.device().sysname())
                    .is_some_and(|codes| codes.contains(&key.key())) {
                    return;
                }
            }
            data.process_input_event(&dh, event)
        })
        .unwrap();

    event_loop
        .handle()
        .insert_source(notifier, move |event, &mut (), data| match event {
            SessionEvent::PauseSession => {
                data.controller_active = false;
                data.home.set_audio_active(false);
                libinput_context.suspend();
                info!("pausing session");

                for backend in data.backend_data.backends.values_mut() {
                    for surface in backend.surfaces.values_mut() {
                        surface.cancel_frame_timers(&data.handle);
                    }
                    backend.drm_output_manager.pause();
                    backend.active_leases.clear();
                    if let Some(lease_global) = backend.leasing_global.as_mut() {
                        lease_global.suspend();
                    }
                }
            }
            SessionEvent::ActivateSession => {
                data.controller_active = true;
                data.home.set_audio_active(true);
                data.handle.insert_idle(|state| {
                    if let Some(window) =
                        state.suspend_return.take().filter(|window| window.alive())
                    {
                        state.home.hide();
                        state.focus_game_or_app(window);
                    }
                });
                info!("resuming session");

                if let Err(err) = libinput_context.resume() {
                    error!("Failed to resume libinput context: {:?}", err);
                }
                for (node, backend) in data
                    .backend_data
                    .backends
                    .iter_mut()
                    .map(|(handle, backend)| (*handle, backend))
                {
                    // if we do not care about flicking (caused by modesetting) we could just
                    // pass true for disable connectors here. this would make sure our drm
                    // device is in a known state (all connectors and planes disabled).
                    // but for demonstration we choose a more optimistic path by leaving the
                    // state as is and assume it will just work. If this assumption fails
                    // we will try to reset the state when trying to queue a frame.
                    backend
                        .drm_output_manager
                        .activate(false)
                        .expect("failed to activate drm backend");
                    if let Some(lease_global) = backend.leasing_global.as_mut() {
                        lease_global.resume::<AnvilState<UdevData>>();
                    }
                    data.handle
                        .insert_idle(move |data| data.render_outputs(node));
                }
            }
        })
        .unwrap();

    crate::gamepad::install(&state, true);
    let active = state.controller_active;
    crate::home::install_runtime(&mut state, active, true);

    #[cfg_attr(not(feature = "egl"), allow(unused_mut))]
    let mut renderer = state.backend_data.gpus.single_renderer(&primary_gpu)
        .map_err(|err| format!("Could not create a renderer on {primary_gpu}: {err}"))?;
    state.shm_state.update_formats(renderer.shm_formats());

    #[cfg(feature = "debug")]
    {
        #[allow(deprecated)]
        let fps_image =
            image::io::Reader::with_format(std::io::Cursor::new(FPS_NUMBERS_PNG), image::ImageFormat::Png)
                .decode()
                .unwrap();
        let fps_texture = renderer
            .import_memory(
                &fps_image.to_rgba8(),
                Fourcc::Abgr8888,
                (fps_image.width() as i32, fps_image.height() as i32).into(),
                false,
            )
            .expect("Unable to upload FPS texture");

        for backend in state.backend_data.backends.values_mut() {
            for surface in backend.surfaces.values_mut() {
                surface.fps_element = Some(FpsElement::new(fps_texture.clone()));
            }
        }
        state.backend_data.fps_texture = Some(fps_texture);
    }

    #[cfg(feature = "egl")]
    {
        info!(?primary_gpu, "Trying to initialize EGL Hardware Acceleration",);
        match renderer.bind_wl_display(&display_handle) {
            Ok(_) => info!("EGL hardware-acceleration enabled"),
            Err(err) => info!(?err, "Failed to initialize EGL hardware-acceleration"),
        }
    }

    // init dmabuf support with format list from our primary gpu
    let dmabuf_formats = renderer.dmabuf_formats();
    let default_feedback = DmabufFeedbackBuilder::new(primary_gpu.dev_id(), dmabuf_formats)
        .build()
        .unwrap();
    let mut dmabuf_state = DmabufState::new();
    let global = dmabuf_state
        .create_global_with_default_feedback::<AnvilState<UdevData>>(&display_handle, &default_feedback);
    state.backend_data.dmabuf_state = Some((dmabuf_state, global));

    let gpus = &mut state.backend_data.gpus;
    state
        .backend_data
        .backends
        .iter_mut()
        .for_each(|(node, backend_data)| {
            // Update the per drm surface dmabuf feedback
            backend_data.surfaces.values_mut().for_each(|surface_data| {
                surface_data.dmabuf_feedback = surface_data.dmabuf_feedback.take().or_else(|| {
                    surface_data.drm_output.with_compositor(|compositor| {
                        get_surface_dmabuf_feedback(
                            primary_gpu,
                            surface_data.render_node,
                            *node,
                            gpus,
                            compositor.surface(),
                        )
                    })
                });
            });
        });

    // Expose syncobj protocol if supported by primary GPU
    if let Some(primary_node) = state
        .backend_data
        .primary_gpu
        .node_with_type(NodeType::Primary)
        .and_then(|x| x.ok())
    {
        if let Some(backend) = state.backend_data.backends.get(&primary_node) {
            let import_device = backend.drm_output_manager.device().device_fd().clone();
            if supports_syncobj_eventfd(&import_device) {
                let syncobj_state =
                    DrmSyncobjState::new::<AnvilState<UdevData>>(&display_handle, import_device);
                state.backend_data.syncobj_state = Some(syncobj_state);
            }
        }
    }

    event_loop
        .handle()
        .insert_source(udev_backend, move |event, _, data| match event {
            UdevEvent::Added { device_id, path } => {
                if let Err(err) = DrmNode::from_dev_id(device_id)
                    .map_err(DeviceAddError::DrmNode)
                    .and_then(|node| data.device_added(node, &path))
                {
                    error!("Skipping device {device_id}: {err}");
                }
            }
            UdevEvent::Changed { device_id } => {
                if let Ok(node) = DrmNode::from_dev_id(device_id) {
                    data.device_changed(node)
                }
            }
            UdevEvent::Removed { device_id } => {
                if let Ok(node) = DrmNode::from_dev_id(device_id) {
                    data.device_removed(node)
                }
            }
        })
        .unwrap();

    /*
     * Start XWayland if supported
     */
    #[cfg(feature = "xwayland")]
    state.start_xwayland();
    if greeter_handoff {
        state.home.begin_greeter_entrance(Instant::now());
    }

    /*
     * And run our loop
     */

    while state.running.load(Ordering::SeqCst) {
        // Seat activation, client I/O and shutdown all wake the event loop.
        let timeout = state.backend_data.session.is_active().then_some(Duration::from_millis(16));
        let result = event_loop.dispatch(timeout, &mut state);
        result.map_err(|err| format!("Native session event loop failed: {err}"))?;
        state.space.refresh();
        state.popups.cleanup();
        display_handle.flush_clients().map_err(|err| format!("Could not flush Wayland clients: {err}"))?;
    }
    Ok(())
}

impl DrmLeaseHandler for AnvilState<UdevData> {
    fn drm_lease_state(&mut self, node: DrmNode) -> &mut DrmLeaseState {
        self.backend_data
            .backends
            .get_mut(&node)
            .unwrap()
            .leasing_global
            .as_mut()
            .unwrap()
    }

    fn lease_request(
        &mut self,
        node: DrmNode,
        request: DrmLeaseRequest,
    ) -> Result<DrmLeaseBuilder, LeaseRejected> {
        let backend = self
            .backend_data
            .backends
            .get(&node)
            .ok_or(LeaseRejected::default())?;

        let drm_device = backend.drm_output_manager.device();
        let mut builder = DrmLeaseBuilder::new(drm_device);
        for conn in request.connectors {
            if let Some((_, crtc)) = backend
                .non_desktop_connectors
                .iter()
                .find(|(handle, _)| *handle == conn)
            {
                builder.add_connector(conn);
                builder.add_crtc(*crtc);
                let planes = drm_device.planes(crtc).map_err(LeaseRejected::with_cause)?;
                let (primary_plane, primary_plane_claim) = planes
                    .primary
                    .iter()
                    .find_map(|plane| {
                        drm_device
                            .claim_plane(plane.handle, *crtc)
                            .map(|claim| (plane, claim))
                    })
                    .ok_or_else(LeaseRejected::default)?;
                builder.add_plane(primary_plane.handle, primary_plane_claim);
                if let Some((cursor, claim)) = planes.cursor.iter().find_map(|plane| {
                    drm_device
                        .claim_plane(plane.handle, *crtc)
                        .map(|claim| (plane, claim))
                }) {
                    builder.add_plane(cursor.handle, claim);
                }
            } else {
                tracing::warn!(?conn, "Lease requested for desktop connector, denying request");
                return Err(LeaseRejected::default());
            }
        }

        Ok(builder)
    }

    fn new_active_lease(&mut self, node: DrmNode, lease: DrmLease) {
        let backend = self.backend_data.backends.get_mut(&node).unwrap();
        backend.active_leases.push(lease);
    }

    fn lease_destroyed(&mut self, node: DrmNode, lease: u32) {
        let backend = self.backend_data.backends.get_mut(&node).unwrap();
        backend.active_leases.retain(|l| l.id() != lease);
    }
}

delegate_drm_lease!(AnvilState<UdevData>);

impl DrmSyncobjHandler for AnvilState<UdevData> {
    fn drm_syncobj_state(&mut self) -> Option<&mut DrmSyncobjState> {
        self.backend_data.syncobj_state.as_mut()
    }
}
smithay::delegate_drm_syncobj!(AnvilState<UdevData>);

pub type RenderSurface = GbmBufferedSurface<GbmAllocator<DrmDeviceFd>, Option<OutputPresentationFeedback>>;

pub type GbmDrmCompositor = DrmCompositor<
    GbmAllocator<DrmDeviceFd>,
    GbmDevice<DrmDeviceFd>,
    Option<OutputPresentationFeedback>,
    DrmDeviceFd,
>;

struct SurfaceData {
    dh: DisplayHandle,
    device_id: DrmNode,
    render_node: Option<DrmNode>,
    global: Option<GlobalId>,
    drm_output: DrmOutput<
        GbmAllocator<DrmDeviceFd>,
        GbmFramebufferExporter<DrmDeviceFd>,
        Option<OutputPresentationFeedback>,
        DrmDeviceFd,
    >,
    inherited_scanout: bool,
    disable_direct_scanout: bool,
    capture_target: crate::capture::CaptureBuffer,
    capture_downsample: crate::capture::CaptureBuffer,
    modes: Vec<smithay::reexports::drm::control::Mode>,
    #[cfg(feature = "debug")]
    fps: fps_ticker::Fps,
    #[cfg(feature = "debug")]
    fps_element: Option<FpsElement<MultiTexture>>,
    dmabuf_feedback: Option<SurfaceDmabufFeedback>,
    last_presentation_time: Option<Time<Monotonic>>,
    vblank_throttle_timer: Option<RegistrationToken>,
    repaint_timer: Option<RegistrationToken>,
}

impl SurfaceData {
    fn cancel_frame_timers(&mut self, handle: &LoopHandle<'_, AnvilState<UdevData>>) {
        for token in [self.repaint_timer.take(), self.vblank_throttle_timer.take()]
            .into_iter()
            .flatten()
        {
            handle.remove(token);
        }
        self.last_presentation_time = None;
    }
}

impl Drop for SurfaceData {
    fn drop(&mut self) {
        if let Some(global) = self.global.take() {
            self.dh.remove_global::<AnvilState<UdevData>>(global);
        }
    }
}

struct BackendData {
    inherited_scanout: bool,
    surfaces: HashMap<crtc::Handle, SurfaceData>,
    non_desktop_connectors: Vec<(connector::Handle, crtc::Handle)>,
    leasing_global: Option<DrmLeaseState>,
    active_leases: Vec<DrmLease>,
    drm_output_manager: DrmOutputManager<
        GbmAllocator<DrmDeviceFd>,
        GbmFramebufferExporter<DrmDeviceFd>,
        Option<OutputPresentationFeedback>,
        DrmDeviceFd,
    >,
    drm_scanner: DrmScanner,
    render_node: Option<DrmNode>,
    registration_token: RegistrationToken,
}

#[derive(Debug, thiserror::Error)]
enum DeviceAddError {
    #[error("Failed to open device using libseat: {0}")]
    DeviceOpen(libseat::Error),
    #[error("Failed to initialize drm device: {0}")]
    DrmDevice(DrmError),
    #[error("Failed to initialize gbm device: {0}")]
    GbmDevice(std::io::Error),
    #[error("Failed to access drm node: {0}")]
    DrmNode(CreateDrmNodeError),
    #[error("Failed to add device to GpuManager: {0}")]
    AddNode(egl::Error),
    #[error("The device has no render node")]
    NoRenderNode,
    #[error("Could not create the DRM renderer: {0}")]
    Renderer(String),
    #[error("Primary GPU is missing")]
    PrimaryGpuMissing,
}

fn get_surface_dmabuf_feedback(
    primary_gpu: DrmNode,
    render_node: Option<DrmNode>,
    scanout_node: DrmNode,
    gpus: &mut GpuManager<GbmGlesBackend<GlesRenderer, DrmDeviceFd>>,
    surface: &DrmSurface,
) -> Option<SurfaceDmabufFeedback> {
    let primary_formats = gpus.single_renderer(&primary_gpu).ok()?.dmabuf_formats();
    let render_formats = if let Some(render_node) = render_node {
        gpus.single_renderer(&render_node).ok()?.dmabuf_formats()
    } else {
        FormatSet::default()
    };

    let all_render_formats = primary_formats
        .iter()
        .chain(render_formats.iter())
        .copied()
        .collect::<FormatSet>();

    let planes = surface.planes().clone();

    // We limit the scan-out tranche to formats we can also render from
    // so that there is always a fallback render path available in case
    // the supplied buffer can not be scanned out directly
    let planes_formats = surface
        .plane_info()
        .formats
        .iter()
        .copied()
        .chain(planes.overlay.into_iter().flat_map(|p| p.formats))
        .collect::<FormatSet>()
        .intersection(&all_render_formats)
        .copied()
        .collect::<FormatSet>();

    let builder = DmabufFeedbackBuilder::new(primary_gpu.dev_id(), primary_formats);
    let render_feedback = if let Some(render_node) = render_node {
        builder
            .clone()
            .add_preference_tranche(render_node.dev_id(), None, render_formats.clone())
            .build()
            .unwrap()
    } else {
        builder.clone().build().unwrap()
    };

    let scanout_feedback = builder
        .add_preference_tranche(
            surface.device_fd().dev_id().unwrap(),
            Some(zwp_linux_dmabuf_feedback_v1::TrancheFlags::Scanout),
            planes_formats,
        )
        .add_preference_tranche(scanout_node.dev_id(), None, render_formats)
        .build()
        .unwrap();

    Some(SurfaceDmabufFeedback {
        render_feedback,
        scanout_feedback,
    })
}

impl AnvilState<UdevData> {
    fn device_added(&mut self, node: DrmNode, path: &Path) -> Result<(), DeviceAddError> {
        // Try to open the device
        let fd = self
            .backend_data
            .session
            .open(
                path,
                OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK,
            )
            .map_err(DeviceAddError::DeviceOpen)?;

        let fd = DrmDeviceFd::new(DeviceFd::from(fd));

        // A single inherited scanout can stay up until the first desktop
        // commit. Reset multi-output layouts so we never leave an unused CRTC
        // showing stale content or have to guess how its connectors are routed.
        let inherited_output = if self.backend_data.starting && self.backend_data.login_started.is_some() {
            single_active_output(&fd).ok().flatten()
        } else {
            None
        };
        let inherited_scanout = inherited_output.is_some();
        let greeter_format = inherited_output
            .filter(|(_, kind)| *kind == connector::Interface::EmbeddedDisplayPort)
            .filter(|_| fd.get_driver().is_ok_and(|driver| driver.name() == "amdgpu"))
            .and_then(|(crtc, _)| inherited_framebuffer_format(&fd, &crtc));
        let (drm, notifier) = DrmDevice::new(fd.clone(), !inherited_scanout)
            .map_err(DeviceAddError::DrmDevice)?;
        let gbm = GbmDevice::new(fd).map_err(DeviceAddError::GbmDevice)?;

        let mut try_initialize_gpu = || {
            let display = unsafe { EGLDisplay::new(gbm.clone()).map_err(DeviceAddError::AddNode)? };
            let egl_device = EGLDevice::device_for_display(&display).map_err(DeviceAddError::AddNode)?;

            let primary = self.backend_data.primary_gpu;
            let is_primary = node == primary || primary.node_with_type(NodeType::Primary)
                .and_then(Result::ok) == Some(node);
            let render_node = if egl_device.is_software() {
                if !is_primary {
                    return Err(DeviceAddError::NoRenderNode);
                }
                info!(%node, "Using Mesa software rendering on the primary DRM device");
                primary
            } else {
                egl_device.try_get_render_node().ok().flatten().unwrap_or(node)
            };
            self.backend_data
                .gpus
                .as_mut()
                .add_node(render_node, gbm.clone())
                .map_err(DeviceAddError::AddNode)?;

            std::result::Result::<DrmNode, DeviceAddError>::Ok(render_node)
        };

        let render_node = try_initialize_gpu()
            .inspect_err(|err| {
                warn!(?err, "failed to initialize gpu");
            })
            .ok();

        let mut allocator = render_node
            .is_some()
            .then(|| GbmAllocator::new(gbm.clone(), GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT))
            .or_else(|| {
                self.backend_data
                    .backends
                    .get(&self.backend_data.primary_gpu)
                    .or_else(|| {
                        self.backend_data
                            .backends
                            .values()
                            .find(|backend| backend.render_node == Some(self.backend_data.primary_gpu))
                    })
                    .map(|backend| backend.drm_output_manager.allocator().clone())
            })
            .ok_or(DeviceAddError::PrimaryGpuMissing)?;

        let framebuffer_exporter = GbmFramebufferExporter::new(gbm.clone(), render_node);

        let supported_formats = if std::env::var("ANVIL_DISABLE_10BIT").is_ok() {
            SUPPORTED_FORMATS_8BIT_ONLY
        } else {
            SUPPORTED_FORMATS
        };
        let mut color_formats = supported_formats.to_vec();
        if let Some(format) = greeter_format {
            let fallback = get_transparent(format.code).unwrap_or(format.code);
            if let Some(index) = color_formats.iter().position(|&code| code == fallback) {
                color_formats.remove(index);
                color_formats.insert(0, fallback);
                if format.code != fallback {
                    color_formats.insert(0, format.code);
                }
                allocator.prefer_format(format);
            }
            eprintln!(
                "PS5-WC sign-in: inherited AMD framebuffer {:?} ({:?})",
                format.code, format.modifier,
            );
        }
        let mut renderer = self.backend_data.gpus
            .single_renderer(&render_node.unwrap_or(self.backend_data.primary_gpu))
            .map_err(|err| DeviceAddError::Renderer(err.to_string()))?;
        let render_formats = renderer
            .as_mut()
            .egl_context()
            .dmabuf_render_formats()
            .iter()
            .filter(|format| render_node.is_some() || format.modifier == Modifier::Linear)
            .copied()
            .collect::<FormatSet>();

        let drm_output_manager = DrmOutputManager::new(
            drm,
            allocator,
            framebuffer_exporter,
            Some(gbm),
            color_formats,
            render_formats,
        );

        let registration_token = self
            .handle
            .insert_source(
                notifier,
                move |event, metadata, data: &mut AnvilState<_>| match event {
                    DrmEvent::VBlank(crtc) => {
                        profiling::scope!("vblank", &format!("{crtc:?}"));
                        data.frame_finish(node, crtc, metadata);
                    }
                    DrmEvent::Error(error) => {
                        error!("{:?}", error);
                    }
                },
            )
            .unwrap();

        self.backend_data.backends.insert(
            node,
            BackendData {
                inherited_scanout,
                registration_token,
                drm_output_manager,
                drm_scanner: DrmScanner::new(),
                non_desktop_connectors: Vec::new(),
                render_node,
                surfaces: HashMap::new(),
                leasing_global: DrmLeaseState::new::<AnvilState<UdevData>>(&self.display_handle, &node)
                    .inspect_err(|err| {
                        warn!(?err, "Failed to initialize drm lease global for: {}", node);
                    })
                    .ok(),
                active_leases: Vec::new(),
            },
        );

        self.device_changed(node);

        Ok(())
    }

    fn connector_connected(&mut self, node: DrmNode, connector: connector::Info, crtc: crtc::Handle) {
        let device = if let Some(device) = self.backend_data.backends.get_mut(&node) {
            device
        } else {
            return;
        };

        let render_node = device.render_node.unwrap_or(self.backend_data.primary_gpu);
        let mut renderer = self.backend_data.gpus.single_renderer(&render_node).unwrap();

        let output_name = format!("{}-{}", connector.interface().as_str(), connector.interface_id());
        info!(?crtc, "Trying to setup connector {}", output_name,);

        let drm_device = device.drm_output_manager.device();

        let non_desktop = drm_device
            .get_properties(connector.handle())
            .ok()
            .and_then(|props| {
                let (info, value) = props
                    .into_iter()
                    .filter_map(|(handle, value)| {
                        let info = drm_device.get_property(handle).ok()?;

                        Some((info, value))
                    })
                    .find(|(info, _)| info.name().to_str() == Ok("non-desktop"))?;

                info.value_type().convert_value(value).as_boolean()
            })
            .unwrap_or(false);

        let display_info = display_info::for_connector(drm_device, connector.handle());

        let make = display_info
            .as_ref()
            .and_then(|info| info.make())
            .unwrap_or_else(|| "Unknown".into());

        let model = display_info
            .as_ref()
            .and_then(|info| info.model())
            .unwrap_or_else(|| "Unknown".into());

        if non_desktop {
            info!("Connector {} is non-desktop, setting up for leasing", output_name);
            device.non_desktop_connectors.push((connector.handle(), crtc));
            if let Some(lease_state) = device.leasing_global.as_mut() {
                lease_state.add_connector::<AnvilState<UdevData>>(
                    connector.handle(),
                    output_name,
                    format!("{} {}", make, model),
                );
            }
        } else {
            let saved = crate::display_settings::saved(&self.home.root, &output_name);
            let preferred_id = connector
                .modes()
                .iter()
                .position(|mode| mode.mode_type().contains(ModeTypeFlags::PREFERRED))
                .unwrap_or(0);

            let mode_id = saved
                .and_then(|(width, height, refresh, _)| {
                    connector.modes().iter().position(|mode| {
                        let mode = WlMode::from(*mode);
                        mode.size.w == width && mode.size.h == height && mode.refresh == refresh
                    })
                })
                .unwrap_or(preferred_id);
            let drm_mode = connector.modes()[mode_id];
            let wl_mode = WlMode::from(drm_mode);

            let (phys_w, phys_h) = connector.size().unwrap_or((0, 0));
            let output = Output::new(
                output_name,
                PhysicalProperties {
                    size: (phys_w as i32, phys_h as i32).into(),
                    subpixel: connector.subpixel().into(),
                    make,
                    model,
                },
            );

            let x = self
                .space
                .outputs()
                .fold(0, |acc, o| acc + self.space.output_geometry(o).unwrap().size.w);
            let position = (x, 0).into();

            for mode in connector.modes() {
                output.add_mode(WlMode::from(*mode));
            }
            output.set_preferred(WlMode::from(connector.modes()[preferred_id]));
            output.change_current_state(
                Some(wl_mode),
                None,
                Some(smithay::output::Scale::Fractional(self.home.scale)),
                Some(position),
            );

            output.user_data().insert_if_missing(|| UdevOutputId {
                crtc,
                device_id: node,
            });

            #[cfg(feature = "debug")]
            let fps_element = self.backend_data.fps_texture.clone().map(FpsElement::new);

            let driver = match drm_device.get_driver() {
                Ok(driver) => driver,
                Err(err) => {
                    warn!("Failed to query drm driver: {}", err);
                    return;
                }
            };

            let mut planes = match drm_device.planes(&crtc) {
                Ok(planes) => planes,
                Err(err) => {
                    warn!("Failed to query crtc planes: {}", err);
                    return;
                }
            };

            // Using an overlay plane on a nvidia card breaks
            if driver.name().to_string_lossy().to_lowercase().contains("nvidia")
                || driver
                    .description()
                    .to_string_lossy()
                    .to_lowercase()
                    .contains("nvidia")
            {
                planes.overlay = vec![];
            }

            let mut initialize = |manager: &mut DrmOutputManager<_, _, _, _>| {
                manager.initialize_output::<_, OutputRenderElements<UdevRenderer<'_>, WindowRenderElement<UdevRenderer<'_>>>>(
                    crtc, drm_mode, &[connector.handle()], &output, Some(planes.clone()),
                    &mut renderer, &DrmOutputRenderElements::default(),
                )
            };
            let mut inherited_scanout = std::mem::take(&mut device.inherited_scanout);
            let mut drm_output = initialize(&mut device.drm_output_manager);
            if inherited_scanout && drm_output.is_err() {
                inherited_scanout = false;
                // Drivers may reject a commit on top of the prior compositor's
                // state. Retry once with the regular clean modeset.
                match device.drm_output_manager.device_mut().reset_state() {
                    Ok(()) => drm_output = initialize(&mut device.drm_output_manager),
                    Err(error) => warn!(?error, "Failed to reset inherited display state"),
                }
            }
            let drm_output = match drm_output {
                Ok(drm_output) => drm_output,
                Err(err) => {
                    warn!("Failed to initialize drm output: {}", err);
                    return;
                }
            };
            let global = output.create_global::<AnvilState<UdevData>>(&self.display_handle);
            self.space.map_output(&output, position);

            let disable_direct_scanout = std::env::var("ANVIL_DISABLE_DIRECT_SCANOUT").is_ok();

            let dmabuf_feedback = drm_output.with_compositor(|compositor| {
                compositor.set_debug_flags(self.backend_data.debug_flags);
                if saved.is_some_and(|(_, _, _, vrr)| vrr) {
                    let _ = compositor.use_vrr(true);
                }

                get_surface_dmabuf_feedback(
                    self.backend_data.primary_gpu,
                    device.render_node,
                    node,
                    &mut self.backend_data.gpus,
                    compositor.surface(),
                )
            });

            let surface = SurfaceData {
                dh: self.display_handle.clone(),
                device_id: node,
                render_node: device.render_node,
                global: Some(global),
                drm_output,
                inherited_scanout,
                disable_direct_scanout,
                capture_target: Default::default(),
                capture_downsample: Default::default(),
                modes: connector.modes().to_vec(),
                #[cfg(feature = "debug")]
                fps: fps_ticker::Fps::default(),
                #[cfg(feature = "debug")]
                fps_element,
                dmabuf_feedback,
                last_presentation_time: None,
                vblank_throttle_timer: None,
                repaint_timer: None,
            };

            device.surfaces.insert(crtc, surface);

            if !self.backend_data.starting {
                self.handle.insert_idle(move |state| {
                    state.render_surface(node, crtc, state.clock.now());
                });
            }
        }
    }

    fn connector_disconnected(&mut self, node: DrmNode, connector: connector::Info, crtc: crtc::Handle) {
        let device = if let Some(device) = self.backend_data.backends.get_mut(&node) {
            device
        } else {
            return;
        };

        if let Some(pos) = device
            .non_desktop_connectors
            .iter()
            .position(|(handle, _)| *handle == connector.handle())
        {
            let _ = device.non_desktop_connectors.remove(pos);
            if let Some(leasing_state) = device.leasing_global.as_mut() {
                leasing_state.withdraw_connector(connector.handle());
            }
        } else {
            if let Some(mut surface) = device.surfaces.remove(&crtc) {
                surface.cancel_frame_timers(&self.handle);
            }

            let output = self
                .space
                .outputs()
                .find(|o| {
                    o.user_data()
                        .get::<UdevOutputId>()
                        .map(|id| id.device_id == node && id.crtc == crtc)
                        .unwrap_or(false)
                })
                .cloned();

            if let Some(output) = output {
                self.space.unmap_output(&output);
            }
        }

        let render_node = device.render_node.unwrap_or(self.backend_data.primary_gpu);
        let mut renderer = self.backend_data.gpus.single_renderer(&render_node).unwrap();
        let _ = device.drm_output_manager.try_to_restore_modifiers::<_, OutputRenderElements<
            UdevRenderer<'_>,
            WindowRenderElement<UdevRenderer<'_>>,
        >>(
            &mut renderer,
            // FIXME: For a flicker free operation we should return the actual elements for this output..
            // Instead we just use black to "simulate" a modeset :)
            &DrmOutputRenderElements::default(),
        );
    }

    fn device_changed(&mut self, node: DrmNode) {
        let device = if let Some(device) = self.backend_data.backends.get_mut(&node) {
            device
        } else {
            return;
        };

        let scan_result = match device
            .drm_scanner
            .scan_connectors(device.drm_output_manager.device())
        {
            Ok(scan_result) => scan_result,
            Err(err) => {
                tracing::warn!(?err, "Failed to scan connectors");
                return;
            }
        };

        for event in scan_result {
            match event {
                DrmScanEvent::Connected {
                    connector,
                    crtc: Some(crtc),
                } => {
                    self.connector_connected(node, connector, crtc);
                }
                DrmScanEvent::Disconnected {
                    connector,
                    crtc: Some(crtc),
                } => {
                    self.connector_disconnected(node, connector, crtc);
                }
                _ => {}
            }
        }

        // fixup window coordinates
        crate::shell::fixup_positions(&mut self.space, self.pointer.current_location());
    }

    fn device_removed(&mut self, node: DrmNode) {
        let device = if let Some(device) = self.backend_data.backends.get_mut(&node) {
            device
        } else {
            return;
        };

        let crtcs: Vec<_> = device
            .drm_scanner
            .crtcs()
            .map(|(info, crtc)| (info.clone(), crtc))
            .collect();

        for (connector, crtc) in crtcs {
            self.connector_disconnected(node, connector, crtc);
        }

        debug!("Surfaces dropped");

        // drop the backends on this side
        if let Some(mut backend_data) = self.backend_data.backends.remove(&node) {
            if let Some(mut leasing_global) = backend_data.leasing_global.take() {
                leasing_global.disable_global::<AnvilState<UdevData>>();
            }

            if let Some(render_node) = backend_data.render_node {
                self.backend_data.gpus.as_mut().remove_node(&render_node);
            }

            self.handle.remove(backend_data.registration_token);

            debug!("Dropping device");
        }

        crate::shell::fixup_positions(&mut self.space, self.pointer.current_location());
    }

    fn frame_finish(&mut self, dev_id: DrmNode, crtc: crtc::Handle, metadata: &mut Option<DrmEventMetadata>) {
        profiling::scope!("frame_finish", &format!("{crtc:?}"));
        if !self.backend_data.session.is_active() {
            return;
        }

        let device_backend = match self.backend_data.backends.get_mut(&dev_id) {
            Some(backend) => backend,
            None => {
                error!("Trying to finish frame on non-existent backend {}", dev_id);
                return;
            }
        };

        let surface = match device_backend.surfaces.get_mut(&crtc) {
            Some(surface) => surface,
            None => {
                error!("Trying to finish frame on non-existent crtc {:?}", crtc);
                return;
            }
        };

        if let Some(timer_token) = surface.vblank_throttle_timer.take() {
            self.handle.remove(timer_token);
        }

        let output = if let Some(output) = self.space.outputs().find(|o| {
            o.user_data().get::<UdevOutputId>()
                == Some(&UdevOutputId {
                    device_id: surface.device_id,
                    crtc,
                })
        }) {
            output.clone()
        } else {
            // somehow we got called with an invalid output
            return;
        };

        let Some(frame_duration) = output
            .current_mode()
            .and_then(|mode| crate::render::refresh_period(mode.refresh))
        else {
            return;
        };

        let tp = metadata.as_ref().and_then(|metadata| match metadata.time {
            smithay::backend::drm::DrmEventTime::Monotonic(tp) => tp.is_zero().not().then_some(tp),
            smithay::backend::drm::DrmEventTime::Realtime(_) => None,
        });

        let seq = metadata.as_ref().map(|metadata| metadata.sequence).unwrap_or(0);

        let (clock, flags) = if let Some(tp) = tp {
            (
                tp.into(),
                wp_presentation_feedback::Kind::Vsync
                    | wp_presentation_feedback::Kind::HwClock
                    | wp_presentation_feedback::Kind::HwCompletion,
            )
        } else {
            (self.clock.now(), wp_presentation_feedback::Kind::Vsync)
        };

        let vblank_remaining_time = surface.last_presentation_time.map(|last_presentation_time| {
            frame_duration.saturating_sub(Time::elapsed(&last_presentation_time, clock))
        });

        if let Some(vblank_remaining_time) = vblank_remaining_time {
            if vblank_remaining_time > frame_duration / 2 {
                static WARN_ONCE: Once = Once::new();
                WARN_ONCE.call_once(|| {
                    warn!("display running faster than expected, throttling vblanks and disabling HwClock")
                });
                let throttled_time = tp
                    .map(|tp| tp.saturating_add(vblank_remaining_time))
                    .unwrap_or(Duration::ZERO);
                let throttled_metadata = DrmEventMetadata {
                    sequence: seq,
                    time: DrmEventTime::Monotonic(throttled_time),
                };
                let timer_token = self
                    .handle
                    .insert_source(Timer::from_duration(vblank_remaining_time), move |_, _, data| {
                        data.frame_finish(dev_id, crtc, &mut Some(throttled_metadata));
                        TimeoutAction::Drop
                    })
                    .expect("failed to register vblank throttle timer");
                surface.vblank_throttle_timer = Some(timer_token);
                return;
            }
        }
        surface.last_presentation_time = Some(clock);

        let submit_result = surface
            .drm_output
            .frame_submitted()
            .map_err(Into::<SwapBuffersError>::into);

        let schedule_render = match submit_result {
            Ok(user_data) => {
                if let Some(mut feedback) = user_data.flatten() {
                    if let Some(start) = self.backend_data.login_started.take() {
                        eprintln!(
                            "PS5-WC sign-in: {} first frame at {:.3}s monotonic ({}ms after compositor entry)",
                            output.name(), clock.as_micros() as f64 / 1_000_000.,
                            Time::elapsed(&start, clock).as_millis(),
                        );
                    }
                    feedback.presented(clock, Refresh::fixed(frame_duration), seq as u64, flags);
                }

                true
            }
            Err(err) => {
                warn!("Error during rendering: {:?}", err);
                match err {
                    SwapBuffersError::AlreadySwapped => true,
                    // If the device has been deactivated do not reschedule, this will be done
                    // by session resume
                    SwapBuffersError::TemporaryFailure(err)
                        if matches!(err.downcast_ref::<DrmError>(), Some(&DrmError::DeviceInactive)) =>
                    {
                        false
                    }
                    SwapBuffersError::TemporaryFailure(err) => matches!(
                        err.downcast_ref::<DrmError>(),
                        Some(DrmError::Access(DrmAccessError {
                            source,
                            ..
                        })) if source.kind() == io::ErrorKind::PermissionDenied
                    ),
                    SwapBuffersError::ContextLost(err) => panic!("Rendering loop lost: {}", err),
                }
            }
        };

        if schedule_render {
            let next_frame_target = clock + frame_duration;

            // What are we trying to solve by introducing a delay here:
            //
            // Basically it is all about latency of client provided buffers.
            // A client driven by frame callbacks will wait for a frame callback
            // to repaint and submit a new buffer. As we send frame callbacks
            // as part of the repaint in the compositor the latency would always
            // be approx. 2 frames. By introducing a delay before we repaint in
            // the compositor we can reduce the latency to approx. 1 frame + the
            // remaining duration from the repaint to the next VBlank.
            //
            // With the delay it is also possible to further reduce latency if
            // the client is driven by presentation feedback. As the presentation
            // feedback is directly sent after a VBlank the client can submit a
            // new buffer during the repaint delay that can hit the very next
            // VBlank, thus reducing the potential latency to below one frame.
            //
            // Choosing a good delay is a topic on its own so we just implement
            // a simple strategy here. We just split the duration between two
            // VBlanks into two steps, one for the client repaint and one for the
            // compositor repaint. Theoretically the repaint in the compositor should
            // be faster so we give the client a bit more time to repaint. On a typical
            // modern system the repaint in the compositor should not take more than 2ms
            // so this should be safe for refresh rates up to at least 120 Hz. For 120 Hz
            // this results in approx. 3.33ms time for repainting in the compositor.
            // A too big delay could result in missing the next VBlank in the compositor.
            //
            // A more complete solution could work on a sliding window analyzing past repaints
            // and do some prediction for the next repaint.
            let repaint_delay = Duration::from_secs_f64(frame_duration.as_secs_f64() * 0.6f64);

            let timer = if self.home.animating()
                || surface
                    .render_node
                    .map(|render_node| render_node != self.backend_data.primary_gpu)
                    .unwrap_or(true)
            {
                // However, if we need to do a copy, that might not be enough.
                // (And without actual comparision to previous frames we cannot really know.)
                // So lets ignore that in those cases to avoid thrashing performance.
                trace!("scheduling repaint timer immediately on {:?}", crtc);
                Timer::immediate()
            } else {
                trace!(
                    "scheduling repaint timer with delay {:?} on {:?}",
                    repaint_delay,
                    crtc
                );
                let wake = clock + repaint_delay;
                Timer::from_duration(Time::elapsed(&self.clock.now(), wake))
            };

            self.schedule_repaint(dev_id, crtc, timer, next_frame_target);
        }
    }

    fn schedule_repaint(
        &mut self,
        node: DrmNode,
        crtc: crtc::Handle,
        timer: Timer,
        frame_target: Time<Monotonic>,
    ) {
        let Some(surface) = self.backend_data.backends.get_mut(&node)
            .and_then(|backend| backend.surfaces.get_mut(&crtc))
        else {
            return;
        };
        if let Some(previous) = surface.repaint_timer.take() {
            self.handle.remove(previous);
        }
        surface.repaint_timer = Some(
            self.handle
                .insert_source(timer, move |_, _, data| {
                    if let Some(surface) = data.backend_data.backends.get_mut(&node)
                        .and_then(|backend| backend.surfaces.get_mut(&crtc))
                    {
                        surface.repaint_timer = None;
                        data.render_surface(node, crtc, frame_target);
                    }
                    TimeoutAction::Drop
                })
                .expect("failed to schedule frame timer"),
        );
    }

    fn render_outputs(&mut self, node: DrmNode) {
        let device_backend = match self.backend_data.backends.get_mut(&node) {
            Some(backend) => backend,
            None => {
                error!("Trying to render on non-existent backend {}", node);
                return;
            }
        };

        let crtcs: Vec<_> = device_backend.surfaces.keys().copied().collect();
        let frame_target = self.clock.now();
        for crtc in crtcs {
            self.render_surface(node, crtc, frame_target);
        }
    }

    fn render_surface(&mut self, node: DrmNode, crtc: crtc::Handle, frame_target: Time<Monotonic>) {
        profiling::scope!("render_surface", &format!("{crtc:?}"));
        if !self.backend_data.session.is_active() {
            return;
        }

        let output = if let Some(output) = self.space.outputs().find(|o| {
            o.user_data().get::<UdevOutputId>()
                == Some(&UdevOutputId {
                    device_id: node,
                    crtc,
                })
        }) {
            output.clone()
        } else {
            // somehow we got called with an invalid output
            return;
        };

        self.pre_repaint(&output, frame_target);
        let animation_time = self.animation_time(frame_target);
        let pointer_visible = self.pointer_recently_moved();

        let device = if let Some(device) = self.backend_data.backends.get_mut(&node) {
            device
        } else {
            return;
        };

        let surface = if let Some(surface) = device.surfaces.get_mut(&crtc) {
            surface
        } else {
            return;
        };

        let start = Instant::now();

        let primary_gpu = self.backend_data.primary_gpu;
        let render_node = surface.render_node.unwrap_or(primary_gpu);
        let mut renderer = if primary_gpu == render_node {
            self.backend_data.gpus.single_renderer(&render_node)
        } else {
            let format = surface.drm_output.format();
            self.backend_data
                .gpus
                .renderer(&primary_gpu, &render_node, format)
        }
        .unwrap();

        let pointer_image = pointer_visible.then(|| {
            // TODO use the output scale for HiDPI cursors.
            let frame = self.backend_data.pointer_image.get_image(1, self.clock.now().into());
            let pointer_images = &mut self.backend_data.pointer_images;
            pointer_images
                .iter()
                .find_map(|(image, texture)| {
                    if image == &frame {
                        Some(texture.clone())
                    } else {
                        None
                    }
                })
                .unwrap_or_else(|| {
                    let buffer = MemoryRenderBuffer::from_slice(
                        &frame.pixels_rgba,
                        Fourcc::Argb8888,
                        (frame.width as i32, frame.height as i32),
                        1,
                        Transform::Normal,
                        None,
                    );
                    pointer_images.push((frame, buffer.clone()));
                    buffer
                })
        });

        let primary_output = self.space.outputs().next() == Some(&output);
        let greeter_entrance =
            self.backend_data.login_started.is_some() || self.home.greeter_entrance_active();
        let home = self
            .home
            .render(&mut renderer, &output, primary_output, animation_time);
        let result = render_surface(
            surface,
            &mut renderer,
            &self.space,
            &output,
            self.pointer.current_location(),
            pointer_image.as_ref(),
            &mut self.backend_data.pointer_element,
            &self.dnd_icon,
            &mut self.cursor_status,
            self.show_window_preview,
            home,
            self.home.cover_underlay(),
            greeter_entrance,
            primary_output.then_some(&mut self.capture),
            animation_time,
        );
        let reschedule = match result {
            Ok((has_rendered, states)) => {
                if has_rendered {
                    surface.inherited_scanout = false;
                }
                let dmabuf_feedback = surface.dmabuf_feedback.clone();
                self.post_repaint(&output, frame_target, dmabuf_feedback, &states);
                if primary_output && has_rendered {
                    if let Some(period) = output
                        .current_mode()
                        .and_then(|mode| crate::render::refresh_period(mode.refresh))
                    {
                        self.home.observe_render_time(start.elapsed(), period);
                    }
                }
                !has_rendered
            }
            Err(err) => {
                warn!("Error during rendering: {:#?}", err);
                let inherited_commit_failed = match &err {
                    SwapBuffersError::ContextLost(error) | SwapBuffersError::TemporaryFailure(error) => {
                        match error.downcast_ref::<DrmError>() {
                            Some(DrmError::TestFailed(_)) => true,
                            Some(DrmError::Access(error)) => error.source.kind() == io::ErrorKind::InvalidInput,
                            _ => false,
                        }
                    }
                    _ => false,
                };
                if inherited_commit_failed && std::mem::take(&mut surface.inherited_scanout) {
                    let reset = device.drm_output_manager.device_mut().reset_state()
                        .and_then(|()| surface.drm_output.with_compositor(|compositor| compositor.reset_state()));
                    if let Err(error) = reset {
                        warn!(?error, "Failed to recover the first display frame");
                    }
                    self.handle.insert_idle(move |state| state.render_surface(node, crtc, state.clock.now()));
                    return;
                }
                match err {
                    SwapBuffersError::AlreadySwapped => false,
                    SwapBuffersError::TemporaryFailure(err) => match err.downcast_ref::<DrmError>() {
                        Some(DrmError::DeviceInactive) => false,
                        Some(DrmError::Access(DrmAccessError { source, .. })) => {
                            source.kind() == io::ErrorKind::PermissionDenied
                        }
                        _ if err.is::<Interrupted>() => {
                            surface.drm_output.reset_buffers();
                            true
                        }
                        _ => false,
                    },
                    SwapBuffersError::ContextLost(err) => match err.downcast_ref::<DrmError>() {
                        Some(DrmError::TestFailed(_)) => {
                            // reset the complete state, disabling all connectors and planes in case we hit a test failed
                            // most likely we hit this after a tty switch when a foreign master changed CRTC <-> connector bindings
                            // and we run in a mismatch
                            device
                                .drm_output_manager
                                .device_mut()
                                .reset_state()
                                .expect("failed to reset drm device");
                            true
                        }
                        _ => panic!("Rendering loop lost: {}", err),
                    },
                }
            }
        };

        if reschedule {
            let Some(period) = output
                .current_mode()
                .and_then(|mode| crate::render::refresh_period(mode.refresh))
            else {
                return;
            };

            // Stay on the scanout timeline when a repaint has no damage.
            // Wake before the target so the next changed frame can reach it.
            let now = self.clock.now();
            let lateness = Time::elapsed(&frame_target, now);
            let advance = (lateness.as_nanos() / period.as_nanos() + 1) as u32;
            let next_frame_target = frame_target + period * advance;
            let budget = if primary_output && (self.home.uses_keyboard() || self.home.animating()) {
                period
            } else {
                period.mul_f64(0.4)
            };
            let reschedule_timeout = Time::elapsed(&now, next_frame_target).saturating_sub(budget);
            trace!(
                "reschedule repaint timer with delay {:?} on {:?}",
                reschedule_timeout,
                crtc,
            );
            let timer = Timer::from_duration(reschedule_timeout);
            self.schedule_repaint(node, crtc, timer, next_frame_target);
        } else {
            let elapsed = start.elapsed();
            tracing::trace!(?elapsed, "rendered surface");
        }

        profiling::finish_frame!();
    }
}

fn single_active_output(fd: &DrmDeviceFd) -> io::Result<Option<(crtc::Info, connector::Interface)>> {
    let resources = fd.resource_handles()?;
    let mut active = None;
    for &handle in resources.crtcs() {
        let crtc = fd.get_crtc(handle)?;
        if crtc.mode().is_some() && active.replace(crtc).is_some() {
            return Ok(None);
        }
    }
    let Some(active) = active else { return Ok(None) };
    let mut interface = None;
    for &handle in resources.connectors() {
        let connector = fd.get_connector(handle, false)?;
        if connector.state() == connector::State::Connected {
            if interface.replace(connector.interface()).is_some() {
                return Ok(None);
            }
            let Some(encoder) = connector.current_encoder() else { return Ok(None) };
            if fd.get_encoder(encoder)?.crtc() != Some(active.handle()) {
                return Ok(None);
            }
        }
    }
    Ok(interface.map(|kind| (active, kind)))
}

fn inherited_framebuffer_format(fd: &DrmDeviceFd, crtc: &crtc::Info) -> Option<Format> {
    let framebuffer = fd.get_planar_framebuffer(crtc.framebuffer()?).ok()?;
    // GETFB2 can create GEM handles on the DRM master. Close each unique handle
    // immediately, as the handoff only needs the metadata on the framebuffer.
    let buffers = framebuffer.buffers();
    for (index, handle) in buffers.iter().enumerate() {
        if !buffers[..index].contains(handle) {
            if let Some(handle) = handle {
                let _ = fd.close_buffer(*handle);
            }
        }
    }
    Some(Format {
        code: framebuffer.pixel_format(),
        modifier: framebuffer.modifier().unwrap_or(Modifier::Invalid),
    })
}

#[allow(clippy::too_many_arguments)]
#[profiling::function]
fn render_surface<'a>(
    surface: &'a mut SurfaceData,
    renderer: &mut UdevRenderer<'a>,
    space: &Space<WindowElement>,
    output: &Output,
    pointer_location: Point<f64, Logical>,
    pointer_image: Option<&MemoryRenderBuffer>,
    pointer_element: &mut PointerElement,
    dnd_icon: &Option<DndIcon>,
    cursor_status: &mut CursorImageStatus,
    show_window_preview: bool,
    home: Vec<CustomRenderElements<UdevRenderer<'a>>>,
    cover_underlay: bool,
    greeter_entrance: bool,
    capture: Option<&mut crate::capture::Capture>,
    presentation: Instant,
) -> Result<(bool, RenderElementStates), SwapBuffersError> {
    let output_geometry = space.output_geometry(output).unwrap();
    let scale = Scale::from(output.current_scale().fractional_scale());

    let mut custom_elements: Vec<CustomRenderElements<_>> = Vec::new();

    if output_geometry.to_f64().contains(pointer_location) {
        let cursor_hotspot = if let CursorImageStatus::Surface(ref surface) = cursor_status {
            compositor::with_states(surface, |states| {
                states
                    .data_map
                    .get::<Mutex<CursorImageAttributes>>()
                    .unwrap()
                    .lock()
                    .unwrap()
                    .hotspot
            })
        } else {
            (0, 0).into()
        };
        let cursor_pos = pointer_location - output_geometry.loc.to_f64();

        if let Some(image) = pointer_image {
            pointer_element.set_buffer(image.clone());
        }

        // draw the cursor as relevant
        {
            // reset the cursor if the surface is no longer alive
            let mut reset = false;
            if let CursorImageStatus::Surface(ref surface) = *cursor_status {
                reset = !surface.alive();
            }
            if reset {
                *cursor_status = CursorImageStatus::default_named();
            }

            pointer_element.set_status(if pointer_image.is_some() {
                cursor_status.clone()
            } else {
                CursorImageStatus::Hidden
            });
        }

        custom_elements.extend(
            pointer_element.render_elements(
                renderer,
                (cursor_pos - cursor_hotspot.to_f64())
                    .to_physical(scale)
                    .to_i32_round(),
                scale,
                1.0,
            ),
        );

        // draw the dnd icon if applicable
        {
            if let Some(icon) = dnd_icon.as_ref() {
                let dnd_icon_pos = (cursor_pos + icon.offset.to_f64())
                    .to_physical(scale)
                    .to_i32_round();
                if icon.surface.alive() {
                    custom_elements.extend(AsRenderElements::<UdevRenderer<'a>>::render_elements(
                        &SurfaceTree::from_surface(&icon.surface),
                        renderer,
                        dnd_icon_pos,
                        scale,
                        1.0,
                    ));
                }
            }
        }
    }

    #[cfg(feature = "debug")]
    if let Some(element) = surface.fps_element.as_mut() {
        element.update_fps(surface.fps.avg().round() as u32);
        surface.fps.tick();
        custom_elements.push(CustomRenderElements::Fps(element.clone()));
    }

    custom_elements.extend(home);
    let (elements, clear_color) = output_elements(
        output,
        space,
        custom_elements,
        renderer,
        show_window_preview,
        cover_underlay,
    );

    // Keep a single display plane through the handoff and entrance animation.
    // The cursor, if moved during sign-in, is composited into that same plane.
    let frame_mode = if greeter_entrance || surface.disable_direct_scanout {
        FrameFlags::empty()
    } else {
        FrameFlags::DEFAULT
    };
    // The full-resolution scratch target can be large. Release both buffers
    // between recordings and after a one-shot screenshot.
    if !capture.as_ref().is_some_and(|capture| capture.recording.active()) {
        surface.capture_target.clear();
        surface.capture_downsample.clear();
    }
    let first_greeter_frame = greeter_entrance && surface.last_presentation_time.is_none();
    let (rendered, states) = surface
        .drm_output
        .render_frame(renderer, &elements, clear_color, frame_mode)
        .map(|render_frame_result| {
            // Wait for the first desktop buffer before handing it to KMS.
            // Later frames can use display fences when the driver supports them.
            if !render_frame_result.is_empty
                && (first_greeter_frame
                    || render_frame_result.needs_sync()
                    || cfg!(feature = "renderer_sync"))
            {
                if let PrimaryPlaneElement::Swapchain(element) = &render_frame_result.primary_element {
                    element.sync.wait()?;
                    if first_greeter_frame {
                        let format = element.buffer().format();
                        eprintln!(
                            "PS5-WC sign-in: first {} buffer {:?} ({:?})",
                            output.name(), format.code, format.modifier,
                        );
                    }
                }
            }
            let capture = capture.and_then(|capture| {
                capture.needed(output, !render_frame_result.is_empty, presentation).then_some(capture)
            });
            if let Some(capture) = capture {
                if let Some(mode) = output.current_mode() {
                    use smithay::backend::renderer::Bind;
                    let size = smithay::utils::Size::from((mode.size.w, mode.size.h));
                    let result = (|| -> Result<(), String> {
                        let buffer = surface.capture_target.get(renderer, size)?;
                        let mut framebuffer = renderer.bind(buffer).map_err(|error| error.to_string())?;
                        let transform = output.current_transform();
                        // The primary buffer is copied in scanout coordinates. Overlay
                        // planes are drawn in desktop coordinates, which can be rotated.
                        let damage = smithay::utils::Rectangle::from_size(mode.size)
                            .merge(smithay::utils::Rectangle::from_size(transform.transform_size(mode.size)));
                        render_frame_result.blit_frame_result(
                            mode.size,
                            transform.invert(),
                            output.current_scale().fractional_scale(),
                            renderer,
                            &mut framebuffer,
                            [damage],
                            std::iter::empty(),
                        ).map_err(|error| error.to_string())?
                            .wait().map_err(|error| error.to_string())?;
                        capture.read(
                            renderer,
                            &framebuffer,
                            size,
                            crate::capture::CaptureSource::Scanout(transform),
                            presentation,
                            &mut surface.capture_downsample,
                        )
                    })();
                    if let Err(error) = result {
                        capture.read_failed(error);
                    }
                }
            }
            Ok((!render_frame_result.is_empty, render_frame_result.states))
        })
        .map_err(|err| match err {
            smithay::backend::drm::compositor::RenderFrameError::PrepareFrame(err) => {
                SwapBuffersError::from(err)
            }
            smithay::backend::drm::compositor::RenderFrameError::RenderFrame(
                OutputDamageTrackerError::Rendering(err),
            ) => SwapBuffersError::from(err),
            _ => unreachable!(),
        })?
        .map_err(|err: Interrupted| SwapBuffersError::TemporaryFailure(Box::new(err)))?;

    update_primary_scanout_output(space, output, dnd_icon, cursor_status, &states);

    if rendered {
        let output_presentation_feedback = take_presentation_feedback(output, space, &states);
        surface
            .drm_output
            .queue_frame(Some(output_presentation_feedback))
            .map_err(Into::<SwapBuffersError>::into)?;
    }

    Ok((rendered, states))
}
