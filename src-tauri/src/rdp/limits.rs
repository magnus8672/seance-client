//! Validate graphics allocations before invoking the dependency's decoders.
use crate::rfb::Error;
use ironrdp_core::{decode_cursor, ReadCursor};
use ironrdp_pdu::{
    bitmap::BitmapUpdateData,
    fast_path::{FastPathHeader, FastPathUpdate, FastPathUpdatePdu, Fragmentation, UpdateCode},
    pointer::PointerUpdateData,
    rdp::headers::{IoChannelPdu, ShareDataPdu},
    slow_path,
    surface_commands::SurfaceCommand,
    Action,
};

const MAX_UPDATE: usize = 48 * 1024 * 1024;
#[derive(Default)]
pub struct GraphicsLimits {
    fragments: Vec<u8>,
    code: Option<UpdateCode>,
}
impl GraphicsLimits {
    pub fn check(
        &mut self,
        action: Action,
        data: &[u8],
        width: u16,
        height: u16,
        io: u16,
    ) -> Result<(), Error> {
        match action {
            Action::FastPath => {
                let mut cursor = ReadCursor::new(data);
                let _: FastPathHeader = decode_cursor(&mut cursor)?;
                while !cursor.is_empty() {
                    let pdu: FastPathUpdatePdu<'_> = decode_cursor(&mut cursor)?;
                    if pdu.compression_flags.is_some_and(|f| !f.is_empty()) {
                        return Err("RDP bulk compression was not negotiated".into());
                    }
                    match pdu.fragmentation {
                        Fragmentation::Single => {
                            if self.code.is_some() {
                                return Err("Interleaved RDP update fragments".into());
                            }
                            validate(pdu.data, pdu.update_code, width, height)?;
                        }
                        Fragmentation::First => {
                            if self.code.is_some() {
                                return Err("Nested RDP update fragments".into());
                            }
                            self.code = Some(pdu.update_code);
                            self.fragments.clear();
                            self.append(pdu.data)?;
                        }
                        Fragmentation::Next | Fragmentation::Last => {
                            if self.code != Some(pdu.update_code) {
                                return Err("Unexpected RDP update fragment".into());
                            }
                            self.append(pdu.data)?;
                            if pdu.fragmentation == Fragmentation::Last {
                                validate(&self.fragments, pdu.update_code, width, height)?;
                                self.code = None;
                                self.fragments.clear();
                            }
                        }
                    }
                }
            }
            Action::X224 => {
                let ctx = ironrdp_pdu::mcs::decode_send_data_indication(data)?;
                if ctx.channel_id == io {
                    if let IoChannelPdu::Data(ctx) =
                        ironrdp_pdu::rdp::headers::decode_io_channel(ctx)?
                    {
                        match ctx.pdu {
                            ShareDataPdu::Update(data) => {
                                let mut c = ReadCursor::new(&data);
                                if slow_path::read_graphics_update_type(&mut c)?
                                    == slow_path::GraphicsUpdateType::Bitmap
                                {
                                    bitmap(
                                        slow_path::decode_slow_path_bitmap(&mut c)?,
                                        width,
                                        height,
                                    )?;
                                }
                            }
                            ShareDataPdu::Pointer(data) => pointer(
                                slow_path::decode_slow_path_pointer(&mut ReadCursor::new(&data))?,
                            )?,
                            _ => {}
                        }
                    }
                }
            }
        }
        Ok(())
    }
    fn append(&mut self, data: &[u8]) -> Result<(), Error> {
        if data.len() > MAX_UPDATE - self.fragments.len() {
            return Err("RDP fragmented graphics exceed 48 MiB".into());
        }
        self.fragments.extend_from_slice(data);
        Ok(())
    }
}
fn validate(data: &[u8], code: UpdateCode, width: u16, height: u16) -> Result<(), Error> {
    if code == UpdateCode::Synchronize {
        return Ok(());
    }
    match FastPathUpdate::decode_with_code(data, code)? {
        FastPathUpdate::Bitmap(b) => bitmap(b, width, height)?,
        FastPathUpdate::Pointer(p) => pointer(p)?,
        FastPathUpdate::SurfaceCommands(commands) => {
            for command in commands {
                if let SurfaceCommand::SetSurfaceBits(bits)
                | SurfaceCommand::StreamSurfaceBits(bits) = command
                {
                    let r = bits.destination;
                    if r.left >= r.right
                        || r.top >= r.bottom
                        || r.right > width
                        || r.bottom > height
                        || bits.extended_bitmap_data.codec_id != 0
                    {
                        return Err("Invalid or unnegotiated RDP surface".into());
                    }
                }
            }
        }
        FastPathUpdate::Palette(_) => {}
    }
    Ok(())
}
fn bitmap(bitmap: BitmapUpdateData<'_>, width: u16, height: u16) -> Result<(), Error> {
    for b in bitmap.rectangles {
        let r = b.rectangle;
        if b.width == 0
            || b.height == 0
            || b.width > 4096
            || b.height > 2400
            || u64::from(b.width) * u64::from(b.height) > 10_000_000
            || r.left > r.right
            || r.top > r.bottom
            || r.right >= width
            || r.bottom >= height
            || ![8, 15, 16, 24, 32].contains(&b.bits_per_pixel)
        {
            return Err("RDP bitmap geometry exceeds limits".into());
        }
    }
    Ok(())
}
fn pointer(p: PointerUpdateData<'_>) -> Result<(), Error> {
    let size = match p {
        PointerUpdateData::Color(p) => Some((p.width, p.height, p.cache_index)),
        PointerUpdateData::New(p) => Some((
            p.color_pointer.width,
            p.color_pointer.height,
            p.color_pointer.cache_index,
        )),
        PointerUpdateData::Large(p) => Some((p.width, p.height, p.cache_index)),
        _ => None,
    };
    if size.is_some_and(|(w, h, index)| w == 0 || h == 0 || w > 384 || h > 384 || index >= 32) {
        return Err("RDP cursor exceeds limits".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn update_reassembly_is_bounded() {
        let mut g = GraphicsLimits::default();
        g.fragments = vec![0; MAX_UPDATE];
        assert!(g.append(&[1]).is_err());
        assert_eq!(g.fragments.len(), MAX_UPDATE);
    }
}
