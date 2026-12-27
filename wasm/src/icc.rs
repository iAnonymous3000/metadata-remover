//! Change only the display name of self-contained v4 RGB matrix profiles.
//! Never discard a profile, convert pixels, or alter color or rights data.
//! ICC.1:2022 §§7.2.18, 7.3, 9.2.43 and 10.13.
use flate2::{write::ZlibEncoder, Compression, Decompress, FlushDecompress, Status};
use std::io::Write;
use std::ops::Range;

const MAX_PROFILE_BYTES: usize = 64 * 1024;

fn number(data: &[u8], offset: usize) -> Option<usize> {
    Some(u32::from_be_bytes(data.get(offset..offset + 4)?.try_into().ok()?) as usize)
}

fn description(profile: &[u8]) -> Option<Range<usize>> {
    if !(132..=MAX_PROFILE_BYTES).contains(&profile.len())
        || !profile.len().is_multiple_of(4)
        || number(profile, 0)? != profile.len()
        || profile[8] != 4
        || profile[9] > 0x40
        || &profile[12..24] != b"mntrRGB XYZ "
        || &profile[36..40] != b"acsp"
        || number(profile, 44)? > 1
        // A recorded ID covers the whole profile, including its description.
        || profile[84..128].iter().any(|&byte| byte != 0)
    {
        return None;
    }

    // Reject unknown extensions and ambiguous storage. Real matrix profiles
    // often share a single curve among all three channels.
    let count = number(profile, 128)?;
    if !(9..=11).contains(&count) {
        return None;
    }
    let table_end = 132 + 12 * count;
    let mut tags = Vec::with_capacity(count);
    let mut desc = None;
    for entry in profile.get(132..table_end)?.chunks_exact(12) {
        let id = &entry[..4];
        let offset = number(entry, 4)?;
        let len = number(entry, 8)?;
        let end = offset.checked_add(len)?;
        if offset < table_end || !offset.is_multiple_of(4) || len < 8 {
            return None;
        }
        let tag = profile.get(offset..end)?;
        let curve = matches!(id, b"rTRC" | b"gTRC" | b"bTRC");
        for &(other, start, stop, is_curve) in &tags {
            if id == other
                || (start < end
                    && offset < stop
                    && !(curve && is_curve && offset == start && end == stop))
            {
                return None;
            }
        }
        tags.push((id, offset, end, curve));
        match (id, &tag[..4]) {
            (b"desc", b"mluc") => {
                // Only a single, contiguous UTF-16BE name. Do not shorten the
                // string or leave trailing fragments in the original storage.
                if len < 28
                    || tag[4..8] != [0; 4]
                    || number(tag, 8)? != 1
                    || number(tag, 12)? != 12
                    || number(tag, 24)? != 28
                    || number(tag, 20)? != len - 28
                    || !len.is_multiple_of(2)
                    || !(6..=2048).contains(&(len - 28))
                {
                    return None;
                }
                desc = Some(offset + 28..end);
            }
            (b"cprt", b"mluc") if len >= 16 => {}
            (b"wtpt" | b"rXYZ" | b"gXYZ" | b"bXYZ", b"XYZ ") if len == 20 => {}
            (b"chad", b"sf32") if len == 44 => {}
            (b"chrm", b"chrm") if len == 36 => {}
            (_, b"curv" | b"para") if curve && len >= 12 => {}
            _ => return None,
        }
    }
    for required in [
        b"cprt", b"wtpt", b"rXYZ", b"gXYZ", b"bXYZ", b"rTRC", b"gTRC", b"bTRC",
    ] {
        if !tags.iter().any(|&(id, ..)| id == required) {
            return None;
        }
    }
    desc
}

// None means an unrecognized layout or a name that should be preserved.
// Some(false) denotes a supported profile already carrying its neutral name.
pub(super) fn rename(profile: &mut [u8]) -> Option<bool> {
    let range = description(profile)?;
    let bytes = &mut profile[range];
    let original: String = char::decode_utf16(
        bytes
            .chunks_exact(2)
            .map(|pair| u16::from_be_bytes([pair[0], pair[1]])),
    )
    .collect::<Result<_, _>>()
    .ok()?;
    let text = original.to_ascii_lowercase();
    if text.contains(['©', '®', '™', '\0'])
        || ["copyright", "(c)", "license", "licence", "rights reserved"]
            .iter()
            .any(|word| text.contains(word))
    {
        return None;
    }
    let label = if bytes.len() >= 24 {
        "Embedded RGB"
    } else {
        "RGB"
    };
    let mut units = label.encode_utf16();
    let mut changed = false;
    for pair in bytes.chunks_exact_mut(2) {
        let replacement = units.next().unwrap_or(32).to_be_bytes();
        changed |= pair != replacement;
        pair.copy_from_slice(&replacement);
    }
    Some(changed)
}

// PNG iCCP and simple PDF Flate streams. Reject trailing or incomplete
// compressed data, and bound inflation independently of the container size.
pub(super) fn rename_zlib(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() > MAX_PROFILE_BYTES {
        return None;
    }
    let mut buf = vec![0; MAX_PROFILE_BYTES + 1];
    let mut reader = Decompress::new(true);
    let status = reader
        .decompress(data, &mut buf, FlushDecompress::Finish)
        .ok()?;
    if status != Status::StreamEnd || reader.total_in() != data.len() as u64 {
        return None;
    }
    buf.truncate(reader.total_out() as usize);
    if !rename(&mut buf)? {
        return Some(data.to_vec());
    }
    let mut writer = ZlibEncoder::new(Vec::new(), Compression::default());
    writer.write_all(&buf).ok()?;
    writer.finish().ok()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    // LittleCMS-generated sRGB matrix profile, with the display name set to
    // "Studio Sample". The three channels legitimately share a TRC.
    pub(crate) const SAMPLE: &[u8] = include_bytes!("../tests/fixtures/profiles/studio.icc");

    pub(crate) fn expected() -> Vec<u8> {
        let mut out = SAMPLE.to_vec();
        let name: Vec<_> = "Embedded RGB "
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect();
        out[292..318].copy_from_slice(&name);
        out
    }

    pub(crate) fn zlib(bytes: &[u8]) -> Vec<u8> {
        let mut writer = ZlibEncoder::new(Vec::new(), Compression::default());
        writer.write_all(bytes).unwrap();
        writer.finish().unwrap()
    }

    #[test]
    fn edits_the_name_only_and_is_stable_on_a_second_pass() {
        let mut p = SAMPLE.to_vec();
        assert_eq!(rename(&mut p), Some(true));
        assert_eq!(p, expected());
        assert_eq!(rename(&mut p), Some(false));
        assert_eq!(p, expected());
    }

    #[test]
    fn leaves_bound_unknown_shared_and_ambiguous_profiles_byte_identical() {
        let rights: Vec<_> = "Copyright XYZ"
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect();
        for (offset, bytes) in [
            (8, &[2u8][..]),
            (12, b"prtr"),
            (36, b"xxxx"),
            (47, &[2]),
            (84, &[7]),
            (96, &[42]),
            (128, &12u32.to_be_bytes()),
            (132, b"priv"),
            (136, &u32::MAX.to_be_bytes()),
            (140, &u32::MAX.to_be_bytes()),
            (148, &264u32.to_be_bytes()), // copyright aliases display name
            (264, b"text"),
            (272, &2u32.to_be_bytes()),
            (284, &25u32.to_be_bytes()),
            (288, &26u32.to_be_bytes()),
            (292, &rights),
            (292, &[0xd8, 0]),
        ] {
            let mut original = SAMPLE.to_vec();
            original[offset..offset + bytes.len()].copy_from_slice(bytes);
            let mut p = original.clone();
            assert_eq!(rename(&mut p), None, "offset {offset}");
            assert_eq!(p, original);
        }
        for n in [0, 127, 132, 291, 317, 587] {
            assert_eq!(rename(&mut SAMPLE[..n].to_vec()), None);
        }
    }

    #[test]
    fn inflates_only_complete_bounded_single_profiles() {
        let compressed = zlib(SAMPLE);
        let result = rename_zlib(&compressed).unwrap();
        assert_eq!(result, zlib(&expected()));
        assert_eq!(rename_zlib(&result).unwrap(), result);
        assert!(rename_zlib(&[compressed.clone(), vec![7]].concat()).is_none());
        assert!(rename_zlib(&compressed[..compressed.len() - 1]).is_none());
        assert!(rename_zlib(&zlib(&vec![0; MAX_PROFILE_BYTES + 1])).is_none());
    }
}
