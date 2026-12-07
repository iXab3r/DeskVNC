//! NVIDIA HEVC Main decoding on Linux. Opening the parser probes the installed
//! CUDA driver, device dimensions and NV12 output capability.
use remote_video_decode::hevc::{DecodeError, HevcAnnexB};
use std::{ffi::c_void, ptr::NonNull};

unsafe extern "C" {
    fn desk_nvdec_main_open(width: u32, height: u32) -> *mut c_void;
    fn desk_nvdec_main_decode(
        handle: *mut c_void,
        data: *const u8,
        len: usize,
        pixels: *mut u8,
    ) -> i32;
    fn desk_hevc_close(handle: *mut c_void);
}

pub struct Decoder {
    handle: NonNull<c_void>,
    size: (u16, u16),
    sets: Option<[Vec<u8>; 3]>,
}

// All calls require exclusive access and push/pop the CUDA context.
unsafe impl Send for Decoder {}
impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { desk_hevc_close(self.handle.as_ptr()) };
    }
}

impl Decoder {
    pub fn open(size: (u16, u16)) -> Result<Self, DecodeError> {
        let handle = unsafe { desk_nvdec_main_open(size.0.into(), size.1.into()) };
        Ok(Self {
            handle: NonNull::new(handle).ok_or(DecodeError::Unavailable)?,
            size,
            sets: None,
        })
    }

    /// With presentation suppressed the driver still decodes every reference.
    pub fn decode(
        &mut self,
        unit: &HevcAnnexB<'_>,
        present: bool,
    ) -> Result<Option<Vec<u8>>, DecodeError> {
        let sets = unit.parameters();
        if unit.size() != self.size || (self.sets.is_none() && !unit.independent()) {
            return Err(DecodeError::Invalid);
        }
        if !sets[0].is_empty() && self.sets.as_ref().is_none_or(|old| &sets != old) {
            if !unit.independent() {
                return Err(DecodeError::Invalid);
            }
            if self.sets.is_some() {
                *self = Self::open(self.size)?;
            }
            self.sets = Some(sets.map(<[u8]>::to_vec));
        }
        let mut pixels =
            present.then(|| vec![0; usize::from(self.size.0) * usize::from(self.size.1) * 4]);
        let out = pixels
            .as_mut()
            .map_or(std::ptr::null_mut(), Vec::as_mut_ptr);
        let status = unsafe {
            desk_nvdec_main_decode(
                self.handle.as_ptr(),
                unit.bytes().as_ptr(),
                unit.bytes().len(),
                out,
            )
        };
        if status != 0 {
            return Err(DecodeError::Platform(status));
        }
        Ok(pixels)
    }
}
