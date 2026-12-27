//! Isolated macOS Metal exercise of the S10B graphics queue, not a product ABI.

#[cfg(target_os = "macos")]
mod display;
#[cfg(all(target_os = "macos", feature = "graphics-lab"))]
mod owner;
#[cfg(target_os = "macos")]
mod shader;
#[cfg(all(test, target_os = "macos"))]
mod triangle;

use std::ffi::{CStr, c_char};
use std::ptr;
use std::time::{Duration, Instant};

use od_machine::graphics_lab::{
    GraphicsCompletion, GraphicsDevice, GraphicsHandle, GraphicsImage, GraphicsInputKind,
    GraphicsOperation, GraphicsStatus, GraphicsWork, LAB_BASE, LAB_SIZE, VERSION,
};
use od_machine::{
    AccessWidth, BusDevice, GuestPhysicalAddress, GuestPhysicalRange, MachineBus, MachineMemoryMap,
    MemoryRegionKind, MemoryRegionSpec, MmioBinding, RamLimits,
};

const MAGIC: u32 = 0x5847_444f;
const ACTION_OPEN: u32 = 1;
const ACTION_SUBMIT: u32 = 2;
const ACTION_ACK: u32 = 3;
const REG_MAGIC: u64 = 0x00;
const REG_VERSION: u64 = 0x04;
const REG_EPOCH: u64 = 0x0c;
const REG_SELECT: u64 = 0x10;
const REG_EXPECT: u64 = 0x14;
const REG_ACTION: u64 = 0x18;
const REG_RESULT: u64 = 0x1c;
const REG_SLOT: u64 = 0x20;
const REG_FENCE: u64 = 0x24;
const REG_STATUS: u64 = 0x28;
const REG_LAST: u64 = 0x30;
const REG_ACK_ID: u64 = 0x34;
const REG_ID: u64 = 0x40;
const REG_OP: u64 = 0x44;
const REG_OBJECT: u64 = 0x48;
const REG_A: u64 = 0x4c;
const REG_B: u64 = 0x50;
const REG_C: u64 = 0x54;
const REG_GPA_LO: u64 = 0x58;
const REG_GPA_HI: u64 = 0x5c;
const REG_BYTES: u64 = 0x60;
const IMAGE_BASE: u64 = 0x20_0000;
const IMAGE_WORDS: usize = 0x20_0000 / 4;
const OP_TARGET: u32 = 1;
const OP_CLEAR: u32 = 5;
const OP_PRESENT: u32 = 7;
const OP_DESTROY: u32 = 8;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(5);
const REPORT_DEVICE_NAME_BYTES: usize = 128;

#[repr(C)]
pub struct GraphicsLabReportV1 {
    pub width: u32,
    pub height: u32,
    pub epoch: u32,
    pub target_fence: u32,
    pub zero_present_fence: u32,
    pub clear_fence: u32,
    pub present_fence: u32,
    pub repeat_present_fence: u32,
    pub destroy_fence: u32,
    pub event_value: u64,
    pub event_completed: u32,
    pub ack_count: u32,
    pub image_hidden: u32,
    pub output_bytes: u64,
    pub device_name: [u8; REPORT_DEVICE_NAME_BYTES],
}

#[repr(C)]
#[derive(Default)]
struct MetalFacts {
    event_value: u64,
    completion_status: i32,
    operation_status: i32,
}

#[repr(C)]
struct MetalContext {
    _opaque: [u8; 0],
}

unsafe extern "C" {
    fn od_graphics_lab_metal_create(out_context: *mut *mut MetalContext) -> i32;
    fn od_graphics_lab_metal_destroy(context: *mut MetalContext);
    fn od_graphics_lab_metal_device_name(context: *const MetalContext) -> *const c_char;
    fn od_graphics_lab_metal_target(
        context: *mut MetalContext,
        width: u32,
        height: u32,
        event_value: u64,
        timeout_ms: u32,
        out_facts: *mut MetalFacts,
    ) -> i32;
    fn od_graphics_lab_metal_clear(
        context: *mut MetalContext,
        rgba: u32,
        event_value: u64,
        timeout_ms: u32,
        out_facts: *mut MetalFacts,
    ) -> i32;
    fn od_graphics_lab_metal_present(
        context: *mut MetalContext,
        width: u32,
        height: u32,
        out_bgrx: *mut u8,
        out_len: usize,
        event_value: u64,
        timeout_ms: u32,
        out_facts: *mut MetalFacts,
    ) -> i32;
    fn od_graphics_lab_metal_destroy_target(
        context: *mut MetalContext,
        out_facts: *mut MetalFacts,
    ) -> i32;
    #[cfg(target_os = "macos")]
    fn od_graphics_lab_metal_create_vertices(
        context: *mut MetalContext,
        id: u32,
        bytes: *const u8,
        len: usize,
    ) -> i32;
    #[cfg(target_os = "macos")]
    fn od_graphics_lab_metal_create_shader(
        context: *mut MetalContext,
        id: u32,
        stage: u32,
        tokens: *const u8,
        token_len: usize,
        msl: *const u8,
        msl_len: usize,
    ) -> i32;
    #[cfg(target_os = "macos")]
    fn od_graphics_lab_metal_destroy_resource(
        context: *mut MetalContext,
        id: u32,
        kind: u32,
    ) -> i32;
    #[cfg(target_os = "macos")]
    fn od_graphics_lab_metal_draw(
        context: *mut MetalContext,
        vertices_id: u32,
        vertex_shader_id: u32,
        pixel_shader_id: u32,
        clockwise_front: u32,
        event_value: u64,
        timeout_ms: u32,
        out_facts: *mut MetalFacts,
    ) -> i32;
    #[cfg(test)]
    fn od_graphics_lab_metal_fail_next_target_allocation_for_test(context: *mut MetalContext);
}

struct LabBus {
    bus: MachineBus,
    handle: GraphicsHandle,
}

impl LabBus {
    fn new() -> Result<Self, i32> {
        let (device, handle) = GraphicsDevice::new();
        let region = GuestPhysicalRange::new(GuestPhysicalAddress::new(LAB_BASE), LAB_SIZE)
            .map_err(|_| 70)?;
        let map = MachineMemoryMap::new(
            36,
            vec![MemoryRegionSpec::new(region, MemoryRegionKind::Mmio)],
        )
        .map_err(|_| 70)?;
        let bus = MachineBus::new(
            map,
            RamLimits::new(0),
            vec![Box::new(device) as Box<dyn BusDevice>],
            vec![MmioBinding {
                region_start: GuestPhysicalAddress::new(LAB_BASE),
                device_index: 0,
            }],
            vec![],
        )
        .map_err(|_| 70)?;
        Ok(Self { bus, handle })
    }

    fn read(&self, offset: u64) -> Result<u32, i32> {
        let address = GuestPhysicalAddress::new(LAB_BASE.checked_add(offset).ok_or(70)?);
        self.bus
            .read_mmio_shared(0, address, AccessWidth::Dword)
            .map(|value| value as u32)
            .map_err(|_| 70)
    }

    fn write(&self, offset: u64, value: u32) -> Result<(), i32> {
        let address = GuestPhysicalAddress::new(LAB_BASE.checked_add(offset).ok_or(70)?);
        self.bus
            .write_mmio_shared(0, address, AccessWidth::Dword, u64::from(value))
            .map_err(|_| 70)
    }

    fn action(&self, epoch: u32, action: u32) -> Result<(), i32> {
        self.write(REG_EXPECT, epoch)?;
        self.write(REG_ACTION, action)?;
        if self.read(REG_RESULT)? != 0 {
            return Err(70);
        }
        Ok(())
    }

    fn open(&self, start: Instant) -> Result<u32, i32> {
        if self.read(REG_MAGIC)? != MAGIC || self.read(REG_VERSION)? != VERSION {
            return Err(70);
        }
        let epoch = self.read(REG_EPOCH)?;
        self.write(REG_SELECT, VERSION)?;
        self.action(epoch, ACTION_OPEN)?;
        self.handle.tick_to(elapsed_ms(start)).map_err(|_| 70)?;
        Ok(epoch)
    }

    fn submit(
        &self,
        clock_start: Instant,
        epoch: u32,
        id: u32,
        op: u32,
        object: u32,
        a: u32,
        b: u32,
    ) -> Result<(GraphicsWork, Instant), i32> {
        self.handle
            .tick_to(elapsed_ms(clock_start))
            .map_err(|_| 70)?;
        for (offset, value) in [
            (REG_EXPECT, epoch),
            (REG_ID, id),
            (REG_OP, op),
            (REG_OBJECT, object),
            (REG_A, a),
            (REG_B, b),
            (REG_C, 0),
            (REG_GPA_LO, 0),
            (REG_GPA_HI, 0),
            (REG_BYTES, 0),
        ] {
            self.write(offset, value)?;
        }
        let submitted_at = Instant::now();
        self.write(REG_ACTION, ACTION_SUBMIT)?;
        if self.read(REG_RESULT)? != 0 || self.read(REG_SLOT)? != 1 || self.read(REG_FENCE)? != id {
            return Err(70);
        }
        Ok((self.handle.take_work().ok_or(70)?, submitted_at))
    }

    fn finish(
        &self,
        clock_start: Instant,
        work: GraphicsWork,
        completion: GraphicsCompletion,
    ) -> Result<GraphicsStatus, i32> {
        self.handle
            .tick_to(elapsed_ms(clock_start))
            .map_err(|_| 70)?;
        match self.read(REG_SLOT)? {
            1 => {
                if !self.handle.complete(work.key, completion) {
                    return Err(70);
                }
            }
            2 => {} // The device timer published TIMEOUT before a late backend completion.
            _ => return Err(70),
        }
        if self.read(REG_SLOT)? != 2
            || self.read(REG_FENCE)? != work.key.fence
            || self.read(REG_EPOCH)? != work.key.epoch
        {
            return Err(70);
        }
        match self.read(REG_STATUS)? {
            0 => Ok(GraphicsStatus::Ok),
            14 => Ok(GraphicsStatus::NoMemory),
            15 => Ok(GraphicsStatus::Timeout),
            16 => Ok(GraphicsStatus::DeviceLost),
            _ => Err(70),
        }
    }

    fn ack(&self, epoch: u32, fence: u32) -> Result<(), i32> {
        self.write(REG_EXPECT, epoch)?;
        self.write(REG_ACK_ID, fence)?;
        self.write(REG_ACTION, ACTION_ACK)?;
        if self.read(REG_RESULT)? != 0 || self.read(REG_SLOT)? != 0 {
            return Err(70);
        }
        Ok(())
    }

    fn read_image_words(&self, count: usize) -> Result<Vec<u8>, i32> {
        let bytes = count.checked_mul(4).ok_or(70)?;
        let mut image = Vec::new();
        image.try_reserve_exact(bytes).map_err(|_| 70)?;
        for index in 0..count {
            let offset = IMAGE_BASE
                .checked_add((index as u64).checked_mul(4).ok_or(70)?)
                .ok_or(70)?;
            image.extend_from_slice(&self.read(offset)?.to_le_bytes());
        }
        Ok(image)
    }

    fn ack_and_verify_hidden(&self, epoch: u32, fence: u32) -> Result<(), i32> {
        self.ack(epoch, fence)?;
        let hidden = self.read_image_words(IMAGE_WORDS)?;
        if hidden.iter().any(|byte| *byte != 0) {
            return Err(70);
        }
        Ok(())
    }
}

fn elapsed_ms(start: Instant) -> u64 {
    start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
}

fn remaining_timeout_ms(start: Instant) -> Result<u32, i32> {
    let remaining = COMMAND_TIMEOUT.checked_sub(start.elapsed()).ok_or(70)?;
    let millis = remaining.as_millis().min(u128::from(u32::MAX)) as u32;
    if millis == 0 { Err(70) } else { Ok(millis) }
}

fn native_status(code: i32) -> GraphicsStatus {
    match code {
        3 => GraphicsStatus::NoMemory,
        5 => GraphicsStatus::Timeout,
        2 => GraphicsStatus::Unsupported,
        8 => GraphicsStatus::Compile,
        _ => GraphicsStatus::DeviceLost,
    }
}

fn process_work(
    work: &GraphicsWork,
    context: *mut MetalContext,
    submitted_at: Instant,
) -> Result<(GraphicsCompletion, MetalFacts), i32> {
    let timeout_ms = match remaining_timeout_ms(submitted_at) {
        Ok(timeout_ms) => timeout_ms,
        Err(_) => {
            return Ok((
                GraphicsCompletion::failed(GraphicsStatus::Timeout),
                MetalFacts::default(),
            ));
        }
    };
    let mut facts = MetalFacts::default();
    let status = unsafe {
        match &work.operation {
            GraphicsOperation::Target { width, height, .. } => od_graphics_lab_metal_target(
                context,
                *width,
                *height,
                u64::from(work.key.fence),
                timeout_ms,
                &mut facts,
            ),
            GraphicsOperation::Clear { rgba, .. } => od_graphics_lab_metal_clear(
                context,
                *rgba,
                u64::from(work.key.fence),
                timeout_ms,
                &mut facts,
            ),
            GraphicsOperation::Present { width, height, .. } => {
                let length = (*width as usize)
                    .checked_mul(*height as usize)
                    .and_then(|n| n.checked_mul(4))
                    .ok_or(70)?;
                let mut bgrx = Vec::new();
                if bgrx.try_reserve_exact(length).is_err() {
                    return Ok((GraphicsCompletion::failed(GraphicsStatus::NoMemory), facts));
                }
                bgrx.resize(length, 0);
                let status = od_graphics_lab_metal_present(
                    context,
                    *width,
                    *height,
                    bgrx.as_mut_ptr(),
                    bgrx.len(),
                    u64::from(work.key.fence),
                    timeout_ms,
                    &mut facts,
                );
                if status == 0 {
                    return Ok((
                        GraphicsCompletion {
                            status: GraphicsStatus::Ok,
                            image: Some(GraphicsImage {
                                width: *width,
                                height: *height,
                                bgrx,
                            }),
                        },
                        facts,
                    ));
                }
                status
            }
            GraphicsOperation::Destroy { .. } => {
                od_graphics_lab_metal_destroy_target(context, &mut facts)
            }
            GraphicsOperation::Vertices { .. }
            | GraphicsOperation::VertexShader { .. }
            | GraphicsOperation::PixelShader { .. }
            | GraphicsOperation::Draw { .. }
            | GraphicsOperation::DestroyInput { .. } => {
                #[cfg(target_os = "macos")]
                return process_programmable_work(work, context, timeout_ms);
                #[cfg(not(target_os = "macos"))]
                return Ok((
                    GraphicsCompletion::failed(GraphicsStatus::Unsupported),
                    facts,
                ));
            }
            GraphicsOperation::Reset => return Err(70),
        }
    };
    if status == 0 {
        Ok((GraphicsCompletion::ok(), facts))
    } else {
        Ok((GraphicsCompletion::failed(native_status(status)), facts))
    }
}

#[cfg(target_os = "macos")]
fn process_programmable_work(
    work: &GraphicsWork,
    context: *mut MetalContext,
    timeout_ms: u32,
) -> Result<(GraphicsCompletion, MetalFacts), i32> {
    let mut facts = MetalFacts::default();
    let status = unsafe {
        match &work.operation {
            GraphicsOperation::Vertices { object, input } => {
                if let Err(error) = shader::validate_vertices(input.as_bytes()) {
                    return Ok((GraphicsCompletion::failed(error.code), facts));
                }
                od_graphics_lab_metal_create_vertices(
                    context,
                    *object,
                    input.as_bytes().as_ptr(),
                    input.as_bytes().len(),
                )
            }
            GraphicsOperation::VertexShader { object, input } => {
                match process_shader_create(
                    context,
                    *object,
                    GraphicsInputKind::VertexShader,
                    shader::Stage::Vertex,
                    input.as_bytes(),
                ) {
                    Ok(status) => status,
                    Err(status) => return Ok((GraphicsCompletion::failed(status), facts)),
                }
            }
            GraphicsOperation::PixelShader { object, input } => {
                match process_shader_create(
                    context,
                    *object,
                    GraphicsInputKind::PixelShader,
                    shader::Stage::Fragment,
                    input.as_bytes(),
                ) {
                    Ok(status) => status,
                    Err(status) => return Ok((GraphicsCompletion::failed(status), facts)),
                }
            }
            GraphicsOperation::Draw {
                vertices,
                vertex_shader,
                pixel_shader,
                ..
            } => od_graphics_lab_metal_draw(
                context,
                *vertices,
                *vertex_shader,
                *pixel_shader,
                1,
                u64::from(work.key.fence),
                timeout_ms,
                &mut facts,
            ),
            GraphicsOperation::DestroyInput { object, kind } => {
                od_graphics_lab_metal_destroy_resource(context, *object, *kind as u32)
            }
            _ => return Err(70),
        }
    };
    if status == 0 {
        Ok((GraphicsCompletion::ok(), facts))
    } else {
        Ok((GraphicsCompletion::failed(native_status(status)), facts))
    }
}

#[cfg(target_os = "macos")]
fn process_shader_create(
    context: *mut MetalContext,
    object: u32,
    kind: GraphicsInputKind,
    stage: shader::Stage,
    tokens: &[u8],
) -> Result<i32, GraphicsStatus> {
    let translated = match shader::translate(tokens, stage) {
        Ok(translated) => translated,
        Err(error) => {
            let stage_name = match error.stage {
                shader::Stage::Vertex => "Vertex",
                shader::Stage::Fragment => "Fragment",
            };
            use std::io::Write as _;
            let _ = writeln!(
                std::io::stderr().lock(),
                "OD_GRAPHICS_SHADER_REJECT object={object} stage={stage_name} word={} status={}",
                error.word_offset,
                error.code as u32,
            );
            return Err(error.code);
        }
    };
    Ok(unsafe {
        od_graphics_lab_metal_create_shader(
            context,
            object,
            kind as u32,
            tokens.as_ptr(),
            tokens.len(),
            translated.msl.as_bytes().as_ptr(),
            translated.msl.len(),
        )
    })
}

fn expected_bgrx(width: u32, height: u32, rgba: u32) -> Result<Vec<u8>, i32> {
    let count = (width as usize).checked_mul(height as usize).ok_or(70)?;
    let length = count.checked_mul(4).ok_or(70)?;
    let pixel = [
        ((rgba >> 16) & 0xff) as u8,
        ((rgba >> 8) & 0xff) as u8,
        (rgba & 0xff) as u8,
        0,
    ];
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(length).map_err(|_| 70)?;
    for _ in 0..count {
        bytes.extend_from_slice(&pixel);
    }
    Ok(bytes)
}

#[cfg(all(feature = "graphics-lab", target_os = "macos"))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_graphics_lab_run_v1(
    width: u32,
    height: u32,
    rgba: u32,
    output: *mut u8,
    output_len: usize,
    report: *mut GraphicsLabReportV1,
) -> i32 {
    if width == 0
        || width > 800
        || height == 0
        || height > 600
        || output.is_null()
        || report.is_null()
    {
        return 64;
    }
    let length = match (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
    {
        Some(length) if length == output_len => length,
        _ => return 64,
    };
    let mut metal = ptr::null_mut();
    let create_status = unsafe { od_graphics_lab_metal_create(&mut metal) };
    if create_status != 0 {
        return if create_status == 2 { 69 } else { 70 };
    }
    let result = run_with_metal(width, height, rgba, output, length, report, metal);
    unsafe {
        od_graphics_lab_metal_destroy(metal);
    }
    result
}

#[cfg(all(feature = "graphics-lab", target_os = "macos"))]
fn run_with_metal(
    width: u32,
    height: u32,
    rgba: u32,
    output: *mut u8,
    output_len: usize,
    report: *mut GraphicsLabReportV1,
    metal: *mut MetalContext,
) -> i32 {
    let clock_start = Instant::now();
    let bus = match LabBus::new() {
        Ok(bus) => bus,
        Err(code) => return code,
    };
    bus.handle.set_backend_status(GraphicsStatus::Ok);
    let epoch = match bus.open(clock_start) {
        Ok(epoch) => epoch,
        Err(code) => return code,
    };
    let mut result = GraphicsLabReportV1 {
        width,
        height,
        epoch,
        target_fence: 0,
        zero_present_fence: 0,
        clear_fence: 0,
        present_fence: 0,
        repeat_present_fence: 0,
        destroy_fence: 0,
        event_value: 0,
        event_completed: 0,
        ack_count: 0,
        image_hidden: 0,
        output_bytes: 0,
        device_name: [0; REPORT_DEVICE_NAME_BYTES],
    };
    let name = unsafe { od_graphics_lab_metal_device_name(metal) };
    if !name.is_null() {
        let source = unsafe { CStr::from_ptr(name) }.to_bytes();
        let count = source.len().min(result.device_name.len().saturating_sub(1));
        result.device_name[..count].copy_from_slice(&source[..count]);
    }

    let target = run_operation(
        &bus,
        clock_start,
        epoch,
        1,
        OP_TARGET,
        1,
        width,
        height,
        metal,
    );
    match target {
        Ok(facts) => {
            result.target_fence = 1;
            result.event_value = facts.event_value;
            result.event_completed = 1;
        }
        Err(code) => return code,
    }
    result.ack_count += 1;

    let zero = match run_present(&bus, clock_start, epoch, 2, 1, width, height, metal) {
        Ok((image, facts)) if image.iter().all(|byte| *byte == 0) => {
            result.zero_present_fence = 2;
            result.event_value = facts.event_value;
            result.event_completed = 1;
        }
        Ok(_) => return 70,
        Err(code) => return code,
    };
    let _ = zero;
    result.ack_count += 1;

    match run_operation(&bus, clock_start, epoch, 3, OP_CLEAR, 1, rgba, 0, metal) {
        Ok(facts) => {
            result.clear_fence = 3;
            result.event_value = facts.event_value;
            result.event_completed = 1;
        }
        Err(code) => return code,
    }
    result.ack_count += 1;

    let expected = match expected_bgrx(width, height, rgba) {
        Ok(bytes) => bytes,
        Err(code) => return code,
    };
    let first = match run_present(&bus, clock_start, epoch, 4, 1, width, height, metal) {
        Ok((image, facts)) if image == expected => {
            result.present_fence = 4;
            result.event_value = facts.event_value;
            result.event_completed = 1;
            image
        }
        Ok(_) => return 70,
        Err(code) => return code,
    };
    result.ack_count += 1;
    let second = match run_present(&bus, clock_start, epoch, 5, 1, width, height, metal) {
        Ok((image, facts)) if image == expected && image == first => {
            result.repeat_present_fence = 5;
            result.event_value = facts.event_value;
            result.event_completed = 1;
            image
        }
        Ok(_) => return 70,
        Err(code) => return code,
    };
    result.ack_count += 1;

    match run_operation(&bus, clock_start, epoch, 6, OP_DESTROY, 1, 0, 0, metal) {
        Ok(facts) => {
            result.destroy_fence = 6;
            result.event_value = facts.event_value;
        }
        Err(code) => return code,
    }
    result.ack_count += 1;
    if bus
        .read_image_words(IMAGE_WORDS)
        .map_or(true, |bytes| bytes.iter().any(|byte| *byte != 0))
        || bus.read(REG_SLOT).ok() != Some(0)
        || second.len() != output_len
    {
        return 70;
    }
    result.image_hidden = 1;
    result.output_bytes = output_len as u64;
    unsafe {
        ptr::copy_nonoverlapping(second.as_ptr(), output, output_len);
        report.write(result);
    }
    0
}

#[cfg(all(feature = "graphics-lab", target_os = "macos"))]
fn run_operation(
    bus: &LabBus,
    clock_start: Instant,
    epoch: u32,
    id: u32,
    op: u32,
    object: u32,
    a: u32,
    b: u32,
    metal: *mut MetalContext,
) -> Result<MetalFacts, i32> {
    let (work, submitted_at) = bus.submit(clock_start, epoch, id, op, object, a, b)?;
    let (completion, facts) = process_work(&work, metal, submitted_at)?;
    let status = bus.finish(clock_start, work, completion)?;
    bus.ack_and_verify_hidden(epoch, id)?;
    if status != GraphicsStatus::Ok {
        return Err(70);
    }
    Ok(facts)
}

#[cfg(all(feature = "graphics-lab", target_os = "macos"))]
fn run_present(
    bus: &LabBus,
    clock_start: Instant,
    epoch: u32,
    id: u32,
    object: u32,
    width: u32,
    height: u32,
    metal: *mut MetalContext,
) -> Result<(Vec<u8>, MetalFacts), i32> {
    // PRESENT's A/B/C/GPA/BYTES fields are zero in the protocol; dimensions live in TARGET.
    let (work, submitted_at) = bus.submit(clock_start, epoch, id, OP_PRESENT, object, 0, 0)?;
    let (completion, facts) = process_work(&work, metal, submitted_at)?;
    let status = bus.finish(clock_start, work, completion)?;
    if status != GraphicsStatus::Ok {
        bus.ack_and_verify_hidden(epoch, id)?;
        return Err(70);
    }
    let pixel_count = (width as usize).checked_mul(height as usize).ok_or(70)?;
    let image = bus.read_image_words(pixel_count)?;
    if bus.read(REG_EPOCH)? != epoch || bus.read(REG_SLOT)? != 2 || bus.read(REG_FENCE)? != id {
        return Err(70);
    }
    bus.ack_and_verify_hidden(epoch, id)?;
    Ok((image, facts))
}

#[cfg(not(all(feature = "graphics-lab", target_os = "macos")))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn od_graphics_lab_run_v1(
    _width: u32,
    _height: u32,
    _rgba: u32,
    _output: *mut u8,
    _output_len: usize,
    _report: *mut GraphicsLabReportV1,
) -> i32 {
    69
}

#[cfg(all(test, feature = "graphics-lab"))]
mod tests {
    use super::*;

    #[test]
    fn backend_allocation_refusal_is_acked_and_a_new_target_can_succeed() {
        let clock = Instant::now();
        let bus = LabBus::new().expect("build isolated graphics bus");
        bus.handle.set_backend_status(GraphicsStatus::Ok);
        let epoch = bus
            .open(clock)
            .expect("OPEN succeeds with backend available");
        let (failed_target, _) = bus
            .submit(clock, epoch, 1, OP_TARGET, 1, 1, 1)
            .expect("TARGET is accepted");
        let status = bus
            .finish(
                clock,
                failed_target,
                GraphicsCompletion::failed(GraphicsStatus::NoMemory),
            )
            .expect("the terminal refusal remains visible");
        assert_eq!(status, GraphicsStatus::NoMemory);
        bus.ack_and_verify_hidden(epoch, 1)
            .expect("failed work can be acknowledged and clears IMAGE");

        let (replacement, _) = bus
            .submit(clock, epoch, 2, OP_TARGET, 2, 1, 1)
            .expect("a new TARGET is accepted after the refusal");
        assert_eq!(
            bus.finish(clock, replacement, GraphicsCompletion::ok())
                .expect("replacement backend allocation completes"),
            GraphicsStatus::Ok
        );
        bus.ack_and_verify_hidden(epoch, 2)
            .expect("replacement result can be acknowledged");
    }

    #[test]
    fn metal_target_allocation_refusal_then_destroy_and_recreate_keeps_monotonic_events() {
        let mut context = ptr::null_mut();
        assert_eq!(unsafe { od_graphics_lab_metal_create(&mut context) }, 0);
        assert!(!context.is_null());
        unsafe { od_graphics_lab_metal_fail_next_target_allocation_for_test(context) };

        let mut facts = MetalFacts::default();
        assert_eq!(
            unsafe { od_graphics_lab_metal_target(context, 1, 1, 1, 5_000, &mut facts) },
            3
        );
        assert_eq!(facts.event_value, 0);
        assert_eq!(facts.completion_status, -1);

        // A refused allocation did not consume an event. The next guest fence may be 2.
        assert_eq!(
            unsafe { od_graphics_lab_metal_target(context, 1, 1, 2, 5_000, &mut facts) },
            0
        );
        assert_eq!(facts.event_value, 2);
        let mut pixel = [0xff; 4];
        assert_eq!(
            unsafe {
                od_graphics_lab_metal_present(
                    context,
                    1,
                    1,
                    pixel.as_mut_ptr(),
                    pixel.len(),
                    3,
                    5_000,
                    &mut facts,
                )
            },
            0
        );
        assert_eq!(pixel, [0, 0, 0, 0]);
        assert_eq!(facts.event_value, 3);
        assert_eq!(
            unsafe { od_graphics_lab_metal_destroy_target(context, &mut facts) },
            0
        );
        assert_eq!(facts.event_value, 3); // CPU cleanup does not signal fence 4.

        assert_eq!(
            unsafe { od_graphics_lab_metal_target(context, 1, 1, 5, 5_000, &mut facts) },
            0
        );
        assert_eq!(facts.event_value, 5);
        pixel = [0xff; 4];
        assert_eq!(
            unsafe {
                od_graphics_lab_metal_present(
                    context,
                    1,
                    1,
                    pixel.as_mut_ptr(),
                    pixel.len(),
                    6,
                    5_000,
                    &mut facts,
                )
            },
            0
        );
        assert_eq!(pixel, [0, 0, 0, 0]);
        assert_eq!(facts.event_value, 6);
        assert_eq!(
            unsafe { od_graphics_lab_metal_destroy_target(context, &mut facts) },
            0
        );
        unsafe { od_graphics_lab_metal_destroy(context) };
    }

    #[test]
    fn stopped_backend_rejects_late_completion_without_reviving_the_queue() {
        let clock = Instant::now();
        let bus = LabBus::new().expect("build isolated graphics bus");
        bus.handle.set_backend_status(GraphicsStatus::Ok);
        let epoch = bus
            .open(clock)
            .expect("OPEN succeeds with backend available");
        let (target, _) = bus
            .submit(clock, epoch, 1, OP_TARGET, 1, 1, 1)
            .expect("TARGET is accepted");
        let key = target.key;
        bus.handle.signal_loss();
        assert_eq!(
            bus.finish(clock, target, GraphicsCompletion::ok())
                .expect("loss publishes a terminal device result"),
            GraphicsStatus::DeviceLost
        );
        bus.ack_and_verify_hidden(epoch, 1)
            .expect("terminal loss can be acknowledged");
        assert!(!bus.handle.complete(key, GraphicsCompletion::ok()));
        assert_eq!(bus.read(REG_SLOT).expect("slot read"), 0);
    }
}
