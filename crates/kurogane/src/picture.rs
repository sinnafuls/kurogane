//! Pictures that people upload, or that a game wrote: decoded with limits and written anew, so
//! that nothing else in the file is kept.

use std::io::Cursor;

/// What the decoder may hold beside the pixels, such as a colour profile.
const DECODER_BYTES: usize = 4 * 1024 * 1024;

/// The PNG again, if it is one and `fits` its width and height. The size is checked before
/// anything is decoded.
pub(crate) fn anew(file: &[u8], fits: impl Fn(u32, u32) -> bool) -> Option<Vec<u8>> {
    let limits = png::Limits {
        bytes: DECODER_BYTES,
    };
    let mut decoder = png::Decoder::new_with_limits(Cursor::new(file), limits);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let header = decoder.read_header_info().ok()?;
    let (width, height) = (header.width, header.height);
    if !fits(width, height) {
        return None;
    }
    let mut reader = decoder.read_info().ok()?;
    let mut pixels = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut pixels).ok()?;
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(frame.color_type);
    encoder.set_depth(frame.bit_depth);
    encoder
        .write_header()
        .ok()?
        .write_image_data(pixels.get(..frame.buffer_size())?)
        .ok()?;
    Some(out)
}
