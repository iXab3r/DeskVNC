//! VideoToolbox decoder for checked low-delay Annex B access units.
#![cfg(target_os = "macos")]

use core_foundation::base::TCFType;
use core_video::pixel_buffer::{
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange, CVPixelBuffer, CVPixelBufferRef,
};
use remote_video_decode::hevc::{DecodeError, HevcAnnexB};
use remote_video_decode::{H264AccessUnit, H264Error};
use std::{ffi::c_void, ptr::NonNull};

extern "C" {
    fn desktop_vt_new(sets: *const *const u8, sizes: *const usize, count: usize) -> *mut c_void;
    fn desktop_vt_hevc_supported() -> bool;
    fn desktop_vt_decode(decoder: *mut c_void, bytes: *const u8, len: usize) -> CVPixelBufferRef;
    fn desktop_vt_free(decoder: *mut c_void);
    fn desktop_vt_rgba(image: CVPixelBufferRef, out: *mut u8, w: usize, h: usize) -> bool;
}

/// A retained immutable decoder output. A pool may reuse it only after the
/// last retain (including GPUI's scene) drops.
#[derive(PartialEq, Eq)]
pub struct Surface(CVPixelBuffer);
// SAFETY: this wrapper never maps its storage for writing. CoreVideo retains
// and immutable image consumers can operate on different threads.
unsafe impl Send for Surface {}
unsafe impl Sync for Surface {}

impl Surface {
    pub fn pixel_buffer(&self) -> CVPixelBuffer {
        self.0.clone()
    }

    pub fn rgba(&self) -> Result<Vec<u8>, H264Error> {
        let (w, h) = (self.0.get_width(), self.0.get_height());
        let mut pixels = vec![0; w * h * 4];
        // SAFETY: size was checked against the negotiated geometry on decode.
        if unsafe { desktop_vt_rgba(self.0.as_concrete_TypeRef(), pixels.as_mut_ptr(), w, h) } {
            Ok(pixels)
        } else {
            Err(H264Error::Decode(
                "VideoToolbox image readback failed".into(),
            ))
        }
    }
}

struct Session(NonNull<c_void>);
// SAFETY: all VT session access needs exclusive access to Decoder.
unsafe impl Send for Session {}
impl Drop for Session {
    fn drop(&mut self) {
        unsafe { desktop_vt_free(self.0.as_ptr()) };
    }
}

#[derive(Default)]
pub struct Decoder {
    session: Option<Session>,
    sps: Vec<u8>,
    pps: Vec<u8>,
    sample: Vec<u8>,
}

impl Decoder {
    pub fn decode(&mut self, unit: &H264AccessUnit<'_>) -> Result<Option<Surface>, H264Error> {
        if !unit.has_picture() || (self.session.is_none() && !unit.can_start_decoder()) {
            return Ok(None);
        }
        let mut sps = None;
        let mut pps = None;
        self.sample.clear();
        let data = unit.bytes();
        let mut offsets = data
            .windows(3)
            .enumerate()
            .filter_map(|(i, b)| (b == [0, 0, 1]).then_some(i))
            .peekable();
        while let Some(start) = offsets.next() {
            let end = offsets.peek().copied().unwrap_or(data.len());
            let mut nal = &data[start + 3..end];
            while nal.last() == Some(&0) {
                nal = &nal[..nal.len() - 1];
            }
            match nal.first().map(|b| b & 31) {
                Some(7) => sps = Some(nal),
                Some(8) => pps = Some(nal),
                Some(1 | 5 | 6) => {
                    self.sample
                        .extend_from_slice(&(nal.len() as u32).to_be_bytes());
                    self.sample.extend_from_slice(nal);
                }
                Some(9..=12) => {}
                _ => return Err(H264Error::AccessUnit),
            }
        }
        if sps.is_some_and(|s| s != self.sps)
            || pps.is_some_and(|p| p != self.pps)
            || self.session.is_none()
        {
            self.session = None;
            let (Some(sps), Some(pps)) = (sps, pps) else {
                return Err(H264Error::AccessUnit);
            };
            if !unit.can_start_decoder() {
                return Ok(None);
            }
            self.session =
                Some(Session::new([sps, pps]).ok_or_else(|| {
                    H264Error::Decode("Hardware H.264 decoder unavailable".into())
                })?);
            self.sps = sps.to_vec();
            self.pps = pps.to_vec();
        }
        let Some(session) = self.session.as_mut() else {
            return Ok(None);
        };
        let result = session.decode(&self.sample, unit.size());
        if result.is_err() {
            self.session = None;
        }
        result.map(Some)
    }
}

impl Session {
    fn new<const N: usize>(sets: [&[u8]; N]) -> Option<Self> {
        let pointers = sets.map(<[u8]>::as_ptr);
        let lengths = sets.map(<[u8]>::len);
        // CoreMedia copies the parameter sets into the format description.
        NonNull::new(unsafe { desktop_vt_new(pointers.as_ptr(), lengths.as_ptr(), N) }).map(Self)
    }

    fn decode(&mut self, sample: &[u8], size: (u16, u16)) -> Result<Surface, H264Error> {
        // SAFETY: the decoder copies the sample and transfers one retained image.
        let ptr = unsafe { desktop_vt_decode(self.0.as_ptr(), sample.as_ptr(), sample.len()) };
        if ptr.is_null() {
            return Err(H264Error::MissingPicture);
        }
        let buffer: CVPixelBuffer = unsafe { TCFType::wrap_under_create_rule(ptr) };
        if (buffer.get_width(), buffer.get_height()) != (usize::from(size.0), usize::from(size.1))
            || buffer.get_pixel_format() != kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
        {
            return Err(H264Error::Geometry);
        }
        Ok(Surface(buffer))
    }
}

/// One low-delay HEVC Main stream on hardware VideoToolbox.
#[derive(Default)]
pub struct HevcDecoder {
    session: Option<Session>,
    sets: [Vec<u8>; 3],
    size: Option<(u16, u16)>,
    sample: Vec<u8>,
}

impl HevcDecoder {
    pub fn supported() -> bool {
        unsafe { desktop_vt_hevc_supported() }
    }

    pub fn decode(&mut self, unit: &HevcAnnexB<'_>) -> Result<Surface, DecodeError> {
        let sets = unit.parameters();
        if self.size != Some(unit.size()) || (!sets[0].is_empty() && sets != self.sets) {
            if !unit.independent() {
                return Err(DecodeError::Invalid);
            }
            self.session = Some(Session::new(sets).ok_or(DecodeError::Unavailable)?);
            self.sets = sets.map(<[u8]>::to_vec);
            self.size = Some(unit.size());
        }
        unit.write_sample(&mut self.sample);
        self.session
            .as_mut()
            .ok_or(DecodeError::Invalid)?
            .decode(&self.sample, unit.size())
            .map_err(|_| DecodeError::Invalid)
    }
}
