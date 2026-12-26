import Darwin
import Foundation
#if canImport(ODShared)
import ODShared
#endif
#if canImport(ODAtomics)
import ODAtomics
#endif
#if canImport(ODHostABI)
import ODHostABI
#endif

// The two channels between VMHost and the child executor of profile 128, protocols/control/EXECUTOR_CHANNELS_V1.md:
//   - the input pipe (VMHost writes, section 2): header `ODEI`, then records of 64 bytes (`od_input_event_v1`);
//   - the frame shared memory (the executor writes, VMHost reads, section 3): two slots, seqlock, `mode_epoch`.
// Both exist only as inherited descriptors of one run of the executor (section 1). Nothing here knows the process.

enum ExecutorChannelError: Error, CustomStringConvertible {
    case setup(String)
    case violation(String)

    var description: String {
        switch self {
        case .setup(let what): return "executor channel: \(what)"
        case .violation(let what): return "executor channel violation: \(what)"
        }
    }
}

// MARK: input pipe

/// Section 2: a one-way pipe, VMHost holds the writing end (non-blocking, no SIGPIPE, close-on-exec), the executor gets the reading end.
final class ExecutorInputPipe {
    static let magic: [UInt8] = Array("ODEI".utf8)
    static let headerLength = 16
    let version: UInt16

    /// The 16 bytes of section 2.1. Version 1 remains the default for existing callers.
    static func header(version: UInt16 = 1) -> [UInt8] {
        var bytes = magic
        bytes += [UInt8(truncatingIfNeeded: version), UInt8(truncatingIfNeeded: version >> 8)]
        bytes += [UInt8(InputEventEncoderV1.recordSize), 0] // record_size 64
        bytes += [UInt8](repeating: 0, count: 8)            // flags, reserved
        return bytes
    }

    enum WriteResult: Equatable {
        /// All 64 bytes are in the pipe: the record is in the ownership of the host side of the executor.
        case written
        /// `EAGAIN`: the pipe is full. The caller repeats THE SAME record later.
        case wouldBlock
        /// `EPIPE`: nobody reads. The channel is dead for good.
        case closed
        case failed(Int32)
    }

    private(set) var readFD: Int32
    private(set) var writeFD: Int32
    private(set) var isDead = false

    /// Creates the pipe and writes the header in one `write(2)` before the executor exists (section 2.1: the buffer is empty).
    init(version: UInt16 = 1) throws {
        guard version == 1 || version == 2 else { throw ExecutorChannelError.setup("unsupported ODEI version \(version)") }
        self.version = version
        var fds: [Int32] = [-1, -1]
        guard pipe(&fds) == 0 else { throw ExecutorChannelError.setup("pipe errno \(errno)") }
        readFD = fds[0]
        writeFD = fds[1]
        do {
            for fd in fds { guard fcntl(fd, F_SETFD, FD_CLOEXEC) == 0 else { throw ExecutorChannelError.setup("FD_CLOEXEC errno \(errno)") } }
            guard fcntl(writeFD, F_SETNOSIGPIPE, 1) == 0 else { throw ExecutorChannelError.setup("F_SETNOSIGPIPE errno \(errno)") }
            let flags = fcntl(writeFD, F_GETFL)
            guard flags >= 0, fcntl(writeFD, F_SETFL, flags | O_NONBLOCK) == 0 else {
                throw ExecutorChannelError.setup("O_NONBLOCK errno \(errno)")
            }
            let header = Self.header(version: version)
            let count = header.withUnsafeBytes { Darwin.write(writeFD, $0.baseAddress, $0.count) }
            guard count == header.count else { throw ExecutorChannelError.setup("header write returned \(count), errno \(errno)") }
        } catch {
            closeReadEnd()
            closeWriteEnd()
            throw error
        }
    }

    deinit { closeReadEnd(); closeWriteEnd() }

    /// One record, one `write(2)`: all 64 bytes or `EAGAIN`, never a part (64 <= PIPE_BUF).
    func write(record: [UInt8]) -> WriteResult {
        precondition(record.count == InputEventEncoderV1.recordSize)
        guard writeFD >= 0, !isDead else { return .closed }
        while true {
            let count = record.withUnsafeBytes { Darwin.write(writeFD, $0.baseAddress, $0.count) }
            if count == record.count { return .written }
            if count < 0 {
                let code = errno
                if code == EINTR { continue }
                if code == EAGAIN || code == EWOULDBLOCK { return .wouldBlock }
                if code == EPIPE { isDead = true; return .closed }
                return .failed(code)
            }
            // A partial write of an atomic record does not exist for a pipe; treat it as a broken channel instead of resending a part.
            isDead = true
            return .failed(EIO)
        }
    }

    /// ODEI v2 display mode request. The remaining 48 bytes are reserved zeroes.
    static func displayModeRecord(_ request: DisplayModeRequest) -> [UInt8] {
        var bytes = request.bytes
        bytes += [UInt8](repeating: 0, count: InputEventEncoderV1.recordSize - bytes.count)
        return bytes
    }

    /// After the spawn: the executor holds its own copy of the reading end.
    func closeReadEnd() {
        if readFD >= 0 { Darwin.close(readFD); readFD = -1 }
    }

    func closeWriteEnd() {
        if writeFD >= 0 { Darwin.close(writeFD); writeFD = -1 }
    }
}

// MARK: frame shared memory

/// Section 3.1. Offsets in bytes.
enum ExecutorFrameLayout {
    /// Section 3.1: the page of Apple Silicon (`vm_page_size`), not 4096: the layout does not depend on the platform.
    static let page = 16_384
    static let objectMagic: [UInt8] = Array("ODEF".utf8)
    static let headerSize = 128
    static let slotHeaderSize = 64
    static let slotCount = 2
    static let pixelFormatBGRX8888: UInt32 = 1
    static let maxSlotCapacity = 37_748_736
    static let capacityGranule = 16_384
    static let maxWidth: UInt32 = 4096
    static let maxHeight: UInt32 = 2304

    // object header
    static let versionOffset = 4
    static let headerSizeOffset = 6
    static let slotCountOffset = 8
    static let formatOffset = 12
    static let slotCapacityOffset = 16
    static let slotStrideOffset = 24
    static let generationOffset = 32
    static let currentSlotOffset = 40
    static let writerStateOffset = 44
    static let framesOversizeOffset = 48
    // slot header
    static let seqOffset = 0
    static let slotGenerationOffset = 8
    static let epochOffset = 16
    static let widthOffset = 24
    static let heightOffset = 28
    static let strideOffset = 32
    static let flagsOffset = 36
    static let boardGenerationOffset = 40
    static let slotReservedOffset = 48
    static let activeFlag: UInt32 = 1

    /// The capacity that holds one frame of `width` x `height` (4 bytes a pixel), rounded up to the granule.
    static func slotCapacity(width: Int, height: Int) -> Int {
        let bytes = width * height * 4
        return (bytes + capacityGranule - 1) / capacityGranule * capacityGranule
    }

    static func slotStride(capacity: Int) -> Int { page + capacity }
    static func objectSize(capacity: Int) -> Int { page + slotCount * slotStride(capacity: capacity) }
    static func slotOffset(_ index: Int, capacity: Int) -> Int { page + index * slotStride(capacity: capacity) }
}

/// Section 3.3 step 1: `frames_oversize` is monotonic, so "the screen mode is not supported" is shown while the counter has grown since the
/// last accepted publication and goes away at the next publication (a mode that fits again).
struct FramesOversizeTracker: Equatable {
    private(set) var seen: UInt64 = 0
    private(set) var atLastPublication: UInt64 = 0

    var screenModeUnsupported: Bool { seen > atLastPublication }

    /// The counter read at a poll. True when it changed.
    @discardableResult
    mutating func observe(_ counter: UInt64) -> Bool {
        guard counter != seen else { return false }
        seen = counter
        return true
    }

    /// A publication was accepted: the mark is lifted.
    mutating func publicationAccepted() { atLastPublication = seen }
}

/// The state of one stable slot read (section 3.3 step 3).
struct ExecutorFrameSlot: Equatable {
    var generation: UInt64
    var epoch: UInt64
    var active: Bool
    var width: UInt32
    var height: UInt32
    var stride: UInt32
    var boardGeneration: UInt64
}

/// Section 1 (VMHost side) and section 3.3: owns the memory object, maps it read-only, and reads the published slot with the seqlock.
final class ExecutorFrameReader {
    /// The descriptor of the executor: read and write. VMHost hands it to the child and closes its copy of the number after the spawn.
    private(set) var executorFD: Int32
    let slotCapacity: Int
    private var base: UnsafeMutableRawPointer
    private let totalSize: Int
    private var lastEpoch: UInt64 = 0
    private var lastGeneration: UInt64 = 0
    /// Counters for the tests and for the diagnostics.
    private(set) var retriesAbandoned = 0
    private(set) var rejectedSlots = 0

    /// Steps of section 1: `shm_open` with a random name, `shm_unlink` at once, one `ftruncate`, close-on-exec, the header written
    /// through a short writable mapping, then the object is mapped read-only for good.
    init(slotCapacity: Int) throws {
        guard slotCapacity > 0, slotCapacity % ExecutorFrameLayout.capacityGranule == 0,
              slotCapacity <= ExecutorFrameLayout.maxSlotCapacity else {
            throw ExecutorChannelError.setup("slot_capacity \(slotCapacity)")
        }
        self.slotCapacity = slotCapacity
        totalSize = ExecutorFrameLayout.objectSize(capacity: slotCapacity)
        var fd: Int32 = -1
        for _ in 0..<8 {
            var random = [UInt8](repeating: 0, count: 8)
            arc4random_buf(&random, random.count)
            let name = "/odef." + random.map { String(format: "%02x", $0) }.joined()
            fd = vmhost_shm_create_excl(name)
            if fd >= 0 {
                if shm_unlink(name) != 0 {
                    let code = errno
                    Darwin.close(fd)
                    throw ExecutorChannelError.setup("shm_unlink errno \(code)")
                }
                break
            }
            if errno != EEXIST { throw ExecutorChannelError.setup("shm_open errno \(errno)") }
        }
        guard fd >= 0 else { throw ExecutorChannelError.setup("shm_open: name collisions") }
        func fail(_ what: String) -> ExecutorChannelError {
            let code = errno
            Darwin.close(fd)
            return ExecutorChannelError.setup("\(what) errno \(code)")
        }
        guard ftruncate(fd, off_t(totalSize)) == 0 else { throw fail("ftruncate") }
        guard fcntl(fd, F_SETFD, FD_CLOEXEC) == 0 else { throw fail("FD_CLOEXEC") }
        guard let writable = mmap(nil, totalSize, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0),
              writable != UnsafeMutableRawPointer(bitPattern: -1) else { throw fail("mmap") }
        // Header of the object (128 bytes; the rest is zero). `generation`, `current_slot` and `writer_state` start at 0.
        for (index, byte) in ExecutorFrameLayout.objectMagic.enumerated() { writable.storeBytes(of: byte, toByteOffset: index, as: UInt8.self) }
        writable.storeBytes(of: UInt16(1).littleEndian, toByteOffset: ExecutorFrameLayout.versionOffset, as: UInt16.self)
        writable.storeBytes(of: UInt16(ExecutorFrameLayout.headerSize).littleEndian, toByteOffset: ExecutorFrameLayout.headerSizeOffset, as: UInt16.self)
        writable.storeBytes(of: UInt32(ExecutorFrameLayout.slotCount).littleEndian, toByteOffset: ExecutorFrameLayout.slotCountOffset, as: UInt32.self)
        writable.storeBytes(of: ExecutorFrameLayout.pixelFormatBGRX8888.littleEndian, toByteOffset: ExecutorFrameLayout.formatOffset, as: UInt32.self)
        writable.storeBytes(of: UInt64(slotCapacity).littleEndian, toByteOffset: ExecutorFrameLayout.slotCapacityOffset, as: UInt64.self)
        writable.storeBytes(of: UInt64(ExecutorFrameLayout.slotStride(capacity: slotCapacity)).littleEndian,
                            toByteOffset: ExecutorFrameLayout.slotStrideOffset, as: UInt64.self)
        munmap(writable, totalSize)
        guard let mapped = mmap(nil, totalSize, PROT_READ, MAP_SHARED, fd, 0),
              mapped != UnsafeMutableRawPointer(bitPattern: -1) else { throw fail("mmap read-only") }
        base = mapped
        executorFD = fd
    }

    deinit {
        munmap(base, totalSize)
        if executorFD >= 0 { Darwin.close(executorFD) }
    }

    /// After the spawn VMHost no longer needs the writable descriptor.
    func closeExecutorDescriptor() {
        if executorFD >= 0 { Darwin.close(executorFD); executorFD = -1 }
    }

    private func word64(_ offset: Int) -> UnsafeMutablePointer<UInt64> {
        base.advanced(by: offset).assumingMemoryBound(to: UInt64.self)
    }

    private func word32(_ offset: Int) -> UnsafeMutablePointer<UInt32> {
        base.advanced(by: offset).assumingMemoryBound(to: UInt32.self)
    }

    /// `writer_state` of the object header: 0 not started, 1 working, 2 finished.
    var writerState: UInt32 { UInt32(littleEndian: odft_load_relaxed_u32(word32(ExecutorFrameLayout.writerStateOffset))) }

    /// `frames_oversize` of the object header (relaxed): frames that the executor did not publish because they exceeded `slot_capacity`.
    /// Not zero means "the screen mode is not supported" (section 3.3 step 1); the last accepted frame stays.
    var framesOversize: UInt64 { UInt64(littleEndian: odft_load_relaxed_u64(word64(ExecutorFrameLayout.framesOversizeOffset))) }

    /// Completed publications; 0 means no frame yet (acquire).
    var generation: UInt64 { UInt64(littleEndian: odft_load_acquire_u64(word64(ExecutorFrameLayout.generationOffset))) }

    enum Poll: Equatable {
        /// Nothing new since the last accepted read (or no frame yet).
        case none
        /// A stable slot with new content. For an active slot the pixels are copied by `copyPixels`.
        case slot(ExecutorFrameSlot, slotIndex: Int)
        /// The executor broke the contract (section 3.3): VMHost stops reading and treats the executor as faulty.
        case fault(String)
    }

    /// Section 3.3 steps 1-3 without the pixel copy: the generation, the slot, its `seq`, the header checked before any pixel is read.
    /// `generation` equal to the last accepted one is `.none`.
    func poll() -> Poll {
        let published = generation
        guard published != 0, published != lastGeneration else { return .none }
        var attempts = 0
        while attempts < 8 {
            attempts += 1
            let current = Int(UInt32(littleEndian: odft_load_relaxed_u32(word32(ExecutorFrameLayout.currentSlotOffset))))
            guard current < ExecutorFrameLayout.slotCount else { return .fault("current_slot \(current)") }
            let slotBase = ExecutorFrameLayout.slotOffset(current, capacity: slotCapacity)
            let seq1 = UInt64(littleEndian: odft_load_acquire_u64(word64(slotBase + ExecutorFrameLayout.seqOffset)))
            if seq1 & 1 == 1 { continue }
            odft_fence_acquire()
            let slot = ExecutorFrameSlot(
                generation: UInt64(littleEndian: odft_load_relaxed_u64(word64(slotBase + ExecutorFrameLayout.slotGenerationOffset))),
                epoch: UInt64(littleEndian: odft_load_relaxed_u64(word64(slotBase + ExecutorFrameLayout.epochOffset))),
                active: UInt32(littleEndian: odft_load_relaxed_u32(word32(slotBase + ExecutorFrameLayout.flagsOffset)))
                    & ExecutorFrameLayout.activeFlag != 0,
                width: UInt32(littleEndian: odft_load_relaxed_u32(word32(slotBase + ExecutorFrameLayout.widthOffset))),
                height: UInt32(littleEndian: odft_load_relaxed_u32(word32(slotBase + ExecutorFrameLayout.heightOffset))),
                stride: UInt32(littleEndian: odft_load_relaxed_u32(word32(slotBase + ExecutorFrameLayout.strideOffset))),
                boardGeneration: UInt64(littleEndian: odft_load_relaxed_u64(word64(slotBase + ExecutorFrameLayout.boardGenerationOffset))))
            let flags = UInt32(littleEndian: odft_load_relaxed_u32(word32(slotBase + ExecutorFrameLayout.flagsOffset)))
            var reservedClear = true
            for index in 0..<2 where odft_load_relaxed_u64(word64(slotBase + ExecutorFrameLayout.slotReservedOffset + 8 * index)) != 0 { reservedClear = false }
            odft_fence_acquire()
            let seq2 = UInt64(littleEndian: odft_load_relaxed_u64(word64(slotBase + ExecutorFrameLayout.seqOffset)))
            if seq1 != seq2 { continue }
            // Checks of section 3.3 step 3, 64-bit arithmetic.
            guard flags & ~ExecutorFrameLayout.activeFlag == 0 else { rejectedSlots += 1; return .fault("slot flags \(flags)") }
            guard reservedClear else { rejectedSlots += 1; return .fault("slot header reserved bytes are not zero") }
            if slot.active {
                guard (1...ExecutorFrameLayout.maxWidth).contains(slot.width), (1...ExecutorFrameLayout.maxHeight).contains(slot.height),
                      UInt64(slot.stride) == UInt64(slot.width) * 4,
                      UInt64(slot.stride) * UInt64(slot.height) <= UInt64(slotCapacity) else {
                    rejectedSlots += 1
                    return .fault("slot mode \(slot.width)x\(slot.height) stride \(slot.stride)")
                }
                guard slot.epoch >= 1 else { rejectedSlots += 1; return .fault("active slot with epoch 0") }
            } else {
                guard slot.width == 0, slot.height == 0, slot.stride == 0 else {
                    rejectedSlots += 1
                    return .fault("inactive slot with a mode")
                }
            }
            guard slot.epoch >= lastEpoch else { rejectedSlots += 1; return .fault("epoch \(slot.epoch) below \(lastEpoch)") }
            lastGeneration = published
            lastEpoch = slot.epoch
            lastSeq = seq1
            return .slot(slot, slotIndex: current)
        }
        retriesAbandoned += 1
        return .none
    }

    private var lastSeq: UInt64 = 0

    /// A new reader of the frames (a viewer that has just connected) wants the current slot again, although its generation was taken.
    func rewind() { lastGeneration = 0 }

    /// Section 3.3 steps 3-4: copies `stride * height` bytes of the slot into `destination` and compares `seq` afterwards.
    /// False means the slot changed under the copy: the copy must not be shown, the next poll reads the new one.
    func copyPixels(slotIndex: Int, slot: ExecutorFrameSlot, into destination: UnsafeMutablePointer<UInt8>, length: Int) -> Bool {
        let bytes = Int(slot.stride) * Int(slot.height)
        guard bytes <= length, slotIndex >= 0, slotIndex < ExecutorFrameLayout.slotCount else { return false }
        let slotBase = ExecutorFrameLayout.slotOffset(slotIndex, capacity: slotCapacity)
        let seq1 = UInt64(littleEndian: odft_load_acquire_u64(word64(slotBase + ExecutorFrameLayout.seqOffset)))
        guard seq1 == lastSeq, seq1 & 1 == 0 else { lastGeneration = 0; return false }
        memcpy(destination, base.advanced(by: slotBase + ExecutorFrameLayout.page), bytes)
        odft_fence_acquire()
        let seq2 = UInt64(littleEndian: odft_load_relaxed_u64(word64(slotBase + ExecutorFrameLayout.seqOffset)))
        if seq1 != seq2 {
            // Read again at the next poll: forget that this generation was taken.
            lastGeneration = 0
            return false
        }
        return true
    }
}
