//! Playback queue. Only the worker touches PCM, FFmpeg and Core Audio control calls.
use super::{
    AudioError, Mix, check,
    device::{Device, queue_layout},
};
use crate::audio::timeline::BUFFER_COUNT;
use std::{
    ffi::c_void,
    ptr, slice,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

type QueueRef = *mut c_void;

// Core Audio's fixed ABI on 64-bit macOS. C owns the buffer and its storage.
#[repr(C)]
struct Format {
    rate: f64,
    format: u32,
    flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels: u32,
    bits: u32,
    reserved: u32,
}

#[repr(C)]
struct Layout {
    tag: u32,
    bitmap: u32,
    descriptions: u32,
    first_description: [u32; 5],
}

#[repr(C)]
struct Buffer {
    capacity: u32,
    data: *mut f32,
    size: u32,
    ready: *const AtomicBool,
    packet_capacity: u32,
    packet_descriptions: *mut c_void,
    packet_count: u32,
}

#[derive(Default)]
#[repr(C)]
struct Timestamp {
    sample_time: f64,
    host_time: u64,
    rate_scalar: f64,
    word_clock: u64,
    smpte: [u32; 6],
    flags: u32,
    reserved: u32,
}

impl Timestamp {
    fn frames(&self) -> Option<i64> {
        // kAudioTimeStampSampleTimeValid. The initial timestamp may be negative.
        (self.flags & 1 != 0 && self.sample_time.is_finite()).then_some(self.sample_time as i64)
    }
}

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioQueueNewOutput(
        format: &Format,
        callback: unsafe extern "C" fn(*mut c_void, QueueRef, *mut Buffer),
        user_data: *mut c_void,
        run_loop: *mut c_void,
        mode: *const c_void,
        flags: u32,
        out: &mut QueueRef,
    ) -> i32;
    fn AudioQueueSetProperty(queue: QueueRef, key: u32, value: *const c_void, bytes: u32) -> i32;
    fn AudioQueueAllocateBuffer(queue: QueueRef, bytes: u32, buf: &mut *mut Buffer) -> i32;
    fn AudioQueueEnqueueBufferWithParameters(
        queue: QueueRef,
        buffer: *mut Buffer,
        num_packets: u32,
        packets: *const c_void,
        trim_start: u32,
        trim_end: u32,
        event_count: u32,
        events: *const c_void,
        requested: *const Timestamp,
        actual: &mut Timestamp,
    ) -> i32;
    fn AudioQueueStart(queue: QueueRef, start: *const Timestamp) -> i32;
    fn AudioQueueStop(queue: QueueRef, immediate: u8) -> i32;
    fn AudioQueueDispose(queue: QueueRef, immediate: u8) -> i32;
    fn AudioQueueGetCurrentTime(
        queue: QueueRef,
        timeline: *mut c_void,
        timestamp: &mut Timestamp,
        discontinuity: *mut u8,
    ) -> i32;
}

// No allocations, locks, control requests or decoding on an audio callback.
// SAFETY: Only our buffers are submitted, each with one stable flag address.
// Queue::drop waits for callbacks to finish before releasing those flags.
unsafe extern "C" fn returned(_: *mut c_void, _: QueueRef, buf: *mut Buffer) {
    unsafe { (*(*buf).ready).store(true, Ordering::Release) };
}

pub(super) struct Queue {
    raw: QueueRef,
    ready: Arc<[AtomicBool; BUFFER_COUNT]>,
    buffers: [*mut Buffer; BUFFER_COUNT],
    next: usize,
    samples: usize,
}

impl Queue {
    pub fn open(device: &Device, mix: Mix, frames: u32) -> Result<Self, AudioError> {
        let channels = mix.mask.count_ones();
        let stride = channels * size_of::<f32>() as u32;
        let format = Format {
            rate: f64::from(mix.rate),
            format: u32::from_be_bytes(*b"lpcm"),
            flags: 1 | 8, // float, packed, native-endian, interleaved
            bytes_per_packet: stride,
            frames_per_packet: 1,
            bytes_per_frame: stride,
            channels,
            bits: 32,
            reserved: 0,
        };
        let mut raw = ptr::null_mut();
        // SAFETY: The queue copies format. A null run loop requests Core Audio's
        // own callback thread. No callback can run before a buffer is submitted.
        check(unsafe {
            AudioQueueNewOutput(
                &format,
                returned,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
                0,
                &mut raw,
            )
        })?;
        let mut queue = Self {
            raw,
            ready: Arc::new(std::array::from_fn(|_| AtomicBool::new(true))),
            buffers: [ptr::null_mut(); BUFFER_COUNT],
            next: 0,
            samples: (frames * channels) as usize,
        };
        // Pin the resolved UID even when following the system default. The
        // player will reopen the output on a change of the default device.
        queue.set_property(b"aqcd", &device.uid())?;
        if !matches!(mix.mask, 3 | 4) {
            // sizeof(AudioChannelLayout) includes one unused description.
            let (tag, bitmap) = queue_layout(mix.mask);
            queue.set_property(
                b"aqcl",
                &Layout {
                    tag,
                    bitmap,
                    descriptions: 0,
                    first_description: [0; 5],
                },
            )?;
        }
        let bytes = frames * stride;
        for (slot, flag) in queue.buffers.iter_mut().zip(queue.ready.iter()) {
            // SAFETY: Core Audio owns each buffer until Dispose. Initialize the
            // samples once so next_buffer can expose an initialized Rust slice.
            unsafe {
                check(AudioQueueAllocateBuffer(raw, bytes, slot))?;
                let buffer = *slot;
                if buffer.is_null()
                    || (*buffer).capacity < bytes
                    || (*buffer).data.is_null()
                    || !(*buffer).data.is_aligned()
                {
                    return Err(AudioError::Device(
                        "Invalid Core Audio output buffer".into(),
                    ));
                }
                (*buffer).ready = flag;
                ptr::write_bytes((*buffer).data, 0, queue.samples);
            }
        }
        Ok(queue)
    }

    fn set_property<T>(&self, key: &[u8; 4], value: &T) -> Result<(), AudioError> {
        check(unsafe {
            AudioQueueSetProperty(
                self.raw,
                u32::from_be_bytes(*key),
                ptr::from_ref(value).cast(),
                size_of::<T>() as u32,
            )
        })
    }

    pub fn next_buffer(&mut self) -> Option<&mut [f32]> {
        if !self.ready[self.next].load(Ordering::Acquire) {
            return None;
        }
        // SAFETY: This slot has either never been enqueued or has been
        // returned. The exclusive borrow ends before the next submission.
        Some(unsafe { slice::from_raw_parts_mut((*self.buffers[self.next]).data, self.samples) })
    }

    pub fn submit(&mut self, samples: usize) -> Result<Option<i64>, AudioError> {
        assert!(samples > 0 && samples <= self.samples);
        let mut stamp = Timestamp::default();
        let slot = self.buffers[self.next];
        // SAFETY: exactly one worker submits, only for the current free slot.
        // PCM needs no packet descriptions. Schedule it at the next available
        // time, requesting the actual start position for A/V synchronization.
        assert!(self.ready[self.next].swap(false, Ordering::AcqRel));
        unsafe {
            (*slot).size = (samples * size_of::<f32>()) as u32;
            check(AudioQueueEnqueueBufferWithParameters(
                self.raw,
                slot,
                0,
                ptr::null(),
                0,
                0,
                0,
                ptr::null(),
                ptr::null(),
                &mut stamp,
            ))?;
        }
        self.next = (self.next + 1) % BUFFER_COUNT;
        Ok(stamp.frames())
    }

    pub fn start(&self) -> Result<(), AudioError> {
        check(unsafe { AudioQueueStart(self.raw, ptr::null()) })
    }

    pub fn time(&self) -> Result<Option<i64>, AudioError> {
        let mut stamp = Timestamp::default();
        let status = unsafe {
            AudioQueueGetCurrentTime(self.raw, ptr::null_mut(), &mut stamp, ptr::null_mut())
        };
        if status == -66678 {
            // kAudioQueueErr_InvalidRunState during startup
            return Ok(None);
        }
        check(status)?;
        Ok(stamp.frames())
    }

    pub fn stop(&mut self) -> Result<(), AudioError> {
        // A synchronous stop also resets the queue and its timeline.
        check(unsafe { AudioQueueStop(self.raw, 1) })?;
        for ready in self.ready.iter() {
            ready.store(true, Ordering::Release);
        }
        self.next = 0;
        Ok(())
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        // Core Audio releases all allocated buffers and finishes callbacks
        // synchronously. Even on a failed disposal, no callback may outlive
        // its flag storage.
        if unsafe { AudioQueueDispose(self.raw, 1) } != 0 {
            std::mem::forget(Arc::clone(&self.ready));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_audio_layouts_and_timestamp_flags_match_the_64_bit_abi() {
        assert_eq!(size_of::<Format>(), 40);
        assert_eq!(size_of::<Layout>(), 32);
        assert_eq!(size_of::<Buffer>(), 56);
        assert_eq!(std::mem::offset_of!(Buffer, ready), 24);
        assert_eq!(size_of::<Timestamp>(), 64);
        assert_eq!(std::mem::offset_of!(Timestamp, flags), 56);
        let mut t = Timestamp {
            sample_time: 172.5,
            ..Timestamp::default()
        };
        assert!(t.frames().is_none());
        t.flags = 1;
        assert_eq!(t.frames(), Some(172));
    }
}
