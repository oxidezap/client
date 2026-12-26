//! Native H.264 preview decoder.
use super::{Arc, RenderImage};

#[derive(Default)]
pub(super) struct PreviewDecoder {
    decoder: Option<openh264::decoder::Decoder>,
    started: bool,
}

impl PreviewDecoder {
    pub(super) fn decode(
        &mut self,
        frame: &oxidezap_ipc::CameraPreviewFrame,
    ) -> Result<Option<Arc<RenderImage>>, String> {
        use openh264::formats::YUVSource as _;
        if !self.started && !frame.keyframe {
            return Ok(None);
        }
        if self.decoder.is_none() {
            self.decoder = Some(openh264::decoder::Decoder::new().map_err(|e| e.to_string())?);
        }
        let decoder = self
            .decoder
            .as_mut()
            .ok_or(crate::tr!(PreviewDecoderIsUnavailable))?;
        let Some(yuv) = decoder.decode(&frame.data).map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        let (width, height) = yuv.dimensions();
        if width == 0 || height == 0 || width.saturating_mul(height) > 1280 * 720 {
            return Err(crate::tr!(PreviewDimensionsExceedTheSupportedLimit).into());
        }
        self.started = true;
        let mut bytes = vec![0; width * height * 4];
        yuv.write_rgba8(&mut bytes);
        for pixel in bytes.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let image = image::RgbaImage::from_raw(width as u32, height as u32, bytes)
            .ok_or(crate::tr!(InvalidPreviewImage))?;
        Ok(Some(Arc::new(RenderImage::new(
            smallvec::SmallVec::from_elem(image::Frame::new(image), 1),
        ))))
    }
}
