//! Test-only observation of project and SDK resource lifetimes in Metal.

use super::*;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant};

pub(super) type NativeContext = super::super::super::MetalContext;

unsafe extern "C" {
    fn od_graphics_lab_metal_probe_new_for_test() -> *mut c_void;
    fn od_graphics_lab_metal_probe_drop_for_test(probe: *mut c_void);
    fn od_graphics_lab_metal_create_observed_for_test(
        out_context: *mut *mut NativeContext,
        failure_site: u32,
        probe: *mut c_void,
    ) -> i32;
    fn od_graphics_lab_metal_probe_read_for_test(probe: *mut c_void, field: u32) -> u32;
    pub(super) fn od_graphics_lab_metal_bindings_for_test(context: *mut NativeContext) -> u32;
}

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub(super) struct Snapshot {
    pub(super) created: [u32; 5],
    pub(super) released: [u32; 5],
    pub(super) seen: u32,
    pub(super) alive: u32,
    pub(super) commits: u32,
    pub(super) callbacks: u32,
    pub(super) sdk: [u32; 4],
}

struct ProbeHandle(NonNull<c_void>);

impl Drop for ProbeHandle {
    fn drop(&mut self) {
        unsafe { od_graphics_lab_metal_probe_drop_for_test(self.0.as_ptr()) };
    }
}

struct ObservedContext(*mut NativeContext);

impl Drop for ObservedContext {
    fn drop(&mut self) {
        // SAFETY: this guard is constructed only after successful creation and
        // owns the context until Drop runs exactly once.
        unsafe { crate::graphics_lab::od_graphics_lab_metal_destroy(self.0) };
    }
}

#[derive(Clone)]
pub(super) struct Probe(Rc<ProbeHandle>);

impl Probe {
    pub(super) fn new() -> Self {
        let raw = unsafe { od_graphics_lab_metal_probe_new_for_test() };
        Self(Rc::new(ProbeHandle(
            NonNull::new(raw).expect("Metal lifetime probe allocation failed"),
        )))
    }

    pub(super) fn create_context(&self, failure_site: u32, out: &mut *mut NativeContext) -> i32 {
        // SAFETY: `self` keeps the opaque probe alive, `out` is a valid pointer
        // to a local context pointer, and the C contract binds one probe to one
        // creation attempt. A successful context is destroyed before the probe.
        unsafe {
            od_graphics_lab_metal_create_observed_for_test(out, failure_site, self.0.0.as_ptr())
        }
    }

    pub(super) fn snapshot(&self) -> Snapshot {
        // The fields are independent atomic reads. Call only after the owning
        // Rust thread has synchronously completed its Metal work; counters are
        // final only once that thread is quiescent.
        let read =
            |field| unsafe { od_graphics_lab_metal_probe_read_for_test(self.0.0.as_ptr(), field) };
        Snapshot {
            created: [read(0), read(1), read(2), read(3), read(4)],
            released: [read(5), read(6), read(7), read(8), read(9)],
            seen: read(10),
            alive: read(11),
            commits: read(12),
            callbacks: read(13),
            sdk: [read(14), read(15), read(16), read(17)],
        }
    }

    pub(super) fn wait_released(&self) -> Snapshot {
        // Bounded polling waits for project deallocations and callback
        // completion, and separately requires every observed SDK weak object
        // to be gone. A weak reference or pending callback cannot count as
        // successful release.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let snapshot = self.snapshot();
            if snapshot.created == snapshot.released
                && snapshot.commits == snapshot.callbacks
                && snapshot.alive == 0
            {
                return snapshot;
            }
            assert!(
                Instant::now() < deadline,
                "Metal resources did not retire: {snapshot:?}"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }
}

#[test]
fn observed_partial_context_initialization_releases_every_created_object() {
    for failure_site in 1..=5 {
        let probe = Probe::new();
        let mut context = std::ptr::dangling_mut::<NativeContext>();
        assert_eq!(probe.create_context(failure_site, &mut context), 3);
        assert!(context.is_null());

        let snapshot = probe.wait_released();
        eprintln!("failure_site={failure_site} {snapshot:?}");
        assert_eq!(snapshot.created, snapshot.released);
        assert_eq!(snapshot.created[0] > 0, failure_site > 1);
        assert_eq!(snapshot.alive, 0);
        assert_eq!(snapshot.sdk, [0; 4]);
        assert_eq!(snapshot.commits, 0);
        assert_eq!(snapshot.callbacks, 0);
    }
}

#[test]
fn host_queue_programmable_b_resources_release_after_destroy_and_context_drop() {
    thread::spawn(|| {
        let probe = Probe::new();
        let mut raw_context = std::ptr::null_mut();
        assert_eq!(probe.create_context(0, &mut raw_context), 0);
        assert!(!raw_context.is_null());
        let context = ObservedContext(raw_context);

        let mut lab = DisplayGraphicsLab::new_programmable(0x10_0000).unwrap();
        let mode = DisplayMode {
            width: 800,
            height: 600,
            stride: 3200,
            format: od_machine::DISPLAY_FORMAT_BGRX8888,
        };
        let revision = lab.set_mode(mode).unwrap();
        open(&mut lab);

        let target = submit_work(&mut lab, 1, 1, 1, 800, 600);
        finish_on_metal(&mut lab, &target, context.0);
        assert_completed(&mut lab, 1, GraphicsStatus::Ok);
        ack(&mut lab, 1);
        let clear = submit_work(&mut lab, 2, 5, 1, 0xff70_1919, 0);
        finish_on_metal(&mut lab, &clear, context.0);
        assert_completed(&mut lab, 2, GraphicsStatus::Ok);
        ack(&mut lab, 2);

        let vertices = crate::graphics_lab::shader::packed_vertices([
            [0.0, 0.5, 0.0],
            [0.5, -0.5, 0.0],
            [-0.5, -0.5, 0.0],
        ]);
        let vertex_shader = crate::graphics_lab::shader::vertex_program();
        let pixel_shader = crate::graphics_lab::shader::fragment_program([1, 1, 0, 1]);
        for (fence, op, object, gpa, bytes, binding) in [
            (3, 2, 3, 0x20_000, vertices.as_slice(), 1 << 1),
            (4, 3, 4, 0x21_000, vertex_shader.as_slice(), 1 << 2),
            (5, 4, 5, 0x22_000, pixel_shader.as_slice(), 1 << 3),
        ] {
            write_ram(&mut lab.bus, gpa, bytes);
            let work = submit_input_work(&mut lab, fence, op, object, gpa, bytes, [0; 3]);
            finish_on_metal(&mut lab, &work, context.0);
            assert_completed(&mut lab, fence, GraphicsStatus::Ok);
            ack(&mut lab, fence);
            assert_ne!(
                unsafe { od_graphics_lab_metal_bindings_for_test(context.0) } & binding,
                0
            );
        }

        write_submit_full(&mut lab, 6, 6, 1, [3, 4, 5], 0, 0);
        let draw = submit_prepared_work(&mut lab);
        finish_on_metal(&mut lab, &draw, context.0);
        assert_completed(&mut lab, 6, GraphicsStatus::Ok);
        ack(&mut lab, 6);
        assert_eq!(
            unsafe { od_graphics_lab_metal_bindings_for_test(context.0) },
            0x7f
        );
        let present = submit_work(&mut lab, 7, 7, 1, 0, 0);
        finish_on_metal(&mut lab, &present, context.0);
        assert_completed(&mut lab, 7, GraphicsStatus::Ok);
        let frame = lab.publish_present(&present, mode, revision).unwrap();
        assert_eq!(frame.generation, 1);
        ack(&mut lab, 7);

        for (fence, object, binding) in [(8, 3, 1 << 1), (9, 4, 1 << 2), (10, 5, 1 << 3)] {
            let destroy = submit_work(&mut lab, fence, 8, object, 0, 0);
            finish_on_metal(&mut lab, &destroy, context.0);
            assert_completed(&mut lab, fence, GraphicsStatus::Ok);
            ack(&mut lab, fence);
            assert_eq!(
                unsafe { od_graphics_lab_metal_bindings_for_test(context.0) } & binding,
                0
            );
        }
        let destroy_target = submit_work(&mut lab, 11, 8, 1, 0, 0);
        finish_on_metal(&mut lab, &destroy_target, context.0);
        assert_completed(&mut lab, 11, GraphicsStatus::Ok);
        ack(&mut lab, 11);
        assert_eq!(
            unsafe { od_graphics_lab_metal_bindings_for_test(context.0) },
            0x70
        );

        drop(context);
        drop(lab);
        let snapshot = probe.wait_released();
        eprintln!("completed B lifecycle {snapshot:?}");
        assert_eq!(snapshot.created, [1, 1, 1, 1, 4]);
        assert_eq!(snapshot.released, snapshot.created);
        assert_eq!(snapshot.commits, 4);
        assert_eq!(snapshot.callbacks, 4);
        assert_eq!(snapshot.sdk, [1, 1, 1, 4]);
        assert_eq!(
            snapshot.seen & 0b1111,
            0b1111,
            "SDK weak capture incomplete"
        );
        assert_eq!(snapshot.alive, 0, "SDK weak resources remain alive");
    })
    .join()
    .expect("lifetime probe thread panicked");
}
