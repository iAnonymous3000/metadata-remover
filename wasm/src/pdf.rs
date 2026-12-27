mod captions;
pub(super) use captions::caption_count;
pub(super) const CAPTION: &str = "Visible PDF annotation";

use crate::{MetadataEntry, MetadataInfo};
use lopdf::{content::Content, Dictionary, Document, Object, ObjectId, Stream};
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::io::Cursor;

pub(super) const ATTACHMENT: &str = "Attachment";

const METADATA_KEYS: [&str; 10] = [
    "Title",
    "Author",
    "Subject",
    "Keywords",
    "Creator",
    "Producer",
    "CreationDate",
    "ModDate",
    "Trapped",
    "Marked",
];

const SENSITIVE_DICT_KEYS: &[&[u8]] = &[
    b"Metadata",
    b"PieceInfo",
    b"MarkInfo",
    b"LastModified",
    b"AF",
    b"EmbeddedFiles",
    b"SpiderInfo",
];

const ANNOTATION_METADATA_KEYS: &[&[u8]] = &[
    b"T",
    b"M",
    b"Contents",
    b"RC",
    b"Subj",
    b"CreationDate",
    b"Popup",
    b"IRT",
    b"NM",
];

const REVIEW_ANNOTATION_SUBTYPES: &[&[u8]] = &[
    b"Text",
    b"FreeText",
    b"Line",
    b"Square",
    b"Circle",
    b"Polygon",
    b"PolyLine",
    b"Highlight",
    b"Underline",
    b"Squiggly",
    b"StrikeOut",
    b"Stamp",
    b"Caret",
    b"Ink",
    b"Popup",
    b"Redact",
];

fn object_to_string(obj: &Object) -> String {
    match obj {
        Object::String(bytes, _) => {
            // Try UTF-16BE first (starts with BOM)
            if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
                let chars: Vec<u16> = bytes[2..]
                    .chunks(2)
                    .filter_map(|chunk| {
                        if chunk.len() == 2 {
                            Some(((chunk[0] as u16) << 8) | (chunk[1] as u16))
                        } else {
                            None
                        }
                    })
                    .collect();
                String::from_utf16_lossy(&chars)
            } else {
                // PDFDocEncoding or ASCII
                String::from_utf8_lossy(bytes).to_string()
            }
        }
        Object::Name(name) => String::from_utf8_lossy(name).to_string(),
        Object::Integer(i) => i.to_string(),
        Object::Real(f) => f.to_string(),
        Object::Boolean(b) => b.to_string(),
        Object::Array(arr) => format!("[{} items]", arr.len()),
        Object::Dictionary(_) => "[Dictionary]".to_string(),
        Object::Stream(_) => "[Stream]".to_string(),
        Object::Null => "null".to_string(),
        Object::Reference(r) => format!("Ref({} {})", r.0, r.1),
    }
}

fn object_subtype_is(dict: &Dictionary, subtype: &[u8]) -> bool {
    dict.get(b"Subtype").and_then(Object::as_name).ok() == Some(subtype)
}

fn annotation_subtype(dict: &Dictionary) -> Option<&[u8]> {
    dict.get(b"Subtype").and_then(Object::as_name).ok()
}

fn is_review_annotation_dict(dict: &Dictionary) -> bool {
    annotation_subtype(dict)
        .map(|subtype| REVIEW_ANNOTATION_SUBTYPES.contains(&subtype))
        .unwrap_or(false)
}

fn metadata_stream_len(doc: &Document, metadata_obj: &Object) -> Option<usize> {
    let metadata_ref = metadata_obj.as_reference().ok()?;
    let metadata_obj = doc.get_object(metadata_ref).ok()?;
    let stream = metadata_obj.as_stream().ok()?;
    Some(stream.content.len())
}

// A two-filter image may carry a second, DCT-specific parameter dictionary.
// Refuse an ambiguous array rather than silently dropping a color transform.
fn wrapper_parameters(stream: &Stream) -> Option<Option<Object>> {
    match stream.dict.get(b"DecodeParms") {
        Err(_) | Ok(Object::Null) => Some(None),
        Ok(Object::Array(params)) if params.len() == 2 && matches!(params[0], Object::Null) => {
            match &params[1] {
                Object::Null => Some(None),
                value @ (Object::Dictionary(_) | Object::Reference(_)) => Some(Some(value.clone())),
                _ => None,
            }
        }
        _ => None,
    }
}

// Decode only a known outer text encoding. Reuse the JPEG cleaner on the
// compressed image, without decoding or re-encoding its pixels.
fn image_jpeg(stream: &Stream) -> Option<Cow<'_, [u8]>> {
    const LIMIT: usize = 32 * 1024 * 1024;
    let filters = stream.filters().ok()?;
    let (last, wrappers) = filters.split_last()?;
    if !matches!(*last, b"DCTDecode" | b"DCT") {
        return None;
    }
    let data = match wrappers {
        [] => Cow::Borrowed(stream.content.as_slice()),
        [outer]
            if matches!(
                *outer,
                b"ASCII85Decode" | b"A85" | b"ASCIIHexDecode" | b"AHx"
            ) && wrapper_parameters(stream).is_some()
                && !stream.dict.has(b"DP")
                && stream.content.len() <= LIMIT =>
        {
            let mut dict = Dictionary::new();
            dict.set("Filter", Object::Name(outer.to_vec()));
            let encoded = Stream::new(dict, stream.content.clone());
            Cow::Owned(encoded.decompressed_content_with_limit(LIMIT).ok()?)
        }
        _ => return None,
    };
    crate::jpeg::validate(&data).ok()?;
    Some(data)
}

fn note_uninspected_images(entries: &mut Vec<MetadataEntry>) {
    if !entries
        .iter()
        .any(|entry| entry.name == "Uninspected PDF images")
    {
        entries.push(MetadataEntry::limited(
            "Uninspected PDF images",
            "Some images or page instructions could not be checked. They may retain location, credit or device information.",
        ));
    }
}

fn collect_image_metadata(
    stream: &Stream,
    entries: &mut Vec<MetadataEntry>,
    total_bytes: &mut usize,
) {
    let Some(jpeg) = image_jpeg(stream) else {
        note_uninspected_images(entries);
        return;
    };
    let info = crate::jpeg::extract_metadata(&jpeg);
    *total_bytes = total_bytes.saturating_add(info.total_metadata_bytes);
    for mut field in info.metadata_found {
        if field.category != "Limited verification" {
            field.category = format!("PDF image / {}", field.category);
        }
        entries.push(field);
    }
}

fn clean_photo(stream: &mut Stream) -> Result<bool, String> {
    let Some(jpeg) = image_jpeg(stream) else {
        return Ok(false);
    };
    let cleaned = crate::jpeg::remove_metadata(&jpeg)?;
    crate::jpeg::validate(&cleaned)?;
    if cleaned == jpeg.as_ref() {
        return Ok(false);
    }
    if matches!(jpeg, Cow::Owned(_)) {
        let params = wrapper_parameters(stream).ok_or("Cannot preserve PDF image parameters")?;
        stream.dict.set("Filter", "DCTDecode");
        stream.dict.remove(b"DecodeParms");
        if let Some(params) = params {
            stream.dict.set("DecodeParms", params);
        }
    }
    stream.set_content(cleaned);
    Ok(true)
}

// Inline images are operands inside page, form or pattern drawing streams.
// Never search/replace binary JPEG delimiters in arbitrary PDF data.
fn drawing_streams(doc: &Document) -> BTreeSet<ObjectId> {
    let mut ids: BTreeSet<_> = doc
        .page_iter()
        .flat_map(|id| doc.get_page_contents(id))
        .collect();
    for (id, obj) in &doc.objects {
        if let Object::Stream(s) = obj {
            if object_subtype_is(&s.dict, b"Form") || s.dict.has(b"PatternType") {
                ids.insert(*id);
            }
        }
    }
    ids
}

fn inline_content(stream: &Stream) -> Result<Option<Content>, ()> {
    const LIMIT: usize = 16 * 1024 * 1024;
    let bytes = stream.get_plain_content_with_limit(LIMIT).map_err(|_| ())?;
    if !bytes.windows(2).any(|s| s == b"BI") {
        return Ok(None);
    }
    let mut content = Content::decode_strict(&bytes).map_err(|_| ())?;
    for op in &mut content.operations {
        if op.operator != "BI" {
            continue;
        }
        // lopdf may skip an undecodable image. Re-encoding an empty BI
        // operation would discard its data, so leave that stream in review.
        let [Object::Stream(image)] = op.operands.as_mut_slice() else {
            return Err(());
        };
        for (short, full) in [("F", "Filter"), ("DP", "DecodeParms")] {
            if let Some(value) = image.dict.remove(short.as_bytes()) {
                if image.dict.has(full.as_bytes()) {
                    return Err(());
                }
                image.dict.set(full, value);
            }
        }
    }
    Ok(Some(content))
}

fn clean_inline_photos(stream: &mut Stream) -> Result<(), String> {
    let Ok(Some(mut content)) = inline_content(stream) else {
        return Ok(());
    };
    let mut changed = false;
    for op in &mut content.operations {
        if let ("BI", [Object::Stream(image)]) = (op.operator.as_str(), op.operands.as_mut_slice())
        {
            changed |= clean_photo(image)?;
        }
    }
    if !changed {
        return Ok(());
    }
    // Reparse and compare every operator, drawing operand and image. A
    // successful re-encode alone does not guarantee the same page content.
    let error = "Cannot preserve PDF drawing instructions while cleaning inline photos.";
    let bytes = content.encode().map_err(|_| error)?;
    let checked = Content::decode_strict(&bytes).map_err(|_| error)?;
    if !checked
        .operations
        .iter()
        .map(|op| (&op.operator, &op.operands))
        .eq(content
            .operations
            .iter()
            .map(|op| (&op.operator, &op.operands)))
    {
        return Err(error.into());
    }
    stream.set_plain_content(bytes);
    stream.compress().map_err(|_| error)?;
    Ok(())
}

// A JPEG can contain one ICC profile while its PDF color space references
// a second, independent stream. Visit explicit ICCBased references only.
// A stream used for another purpose (e.g. an output intent) stays intact.
#[derive(Default)]
struct DocumentFeatures {
    profiles: BTreeSet<ObjectId>,
    other: BTreeSet<ObjectId>,
    output_intent: bool,
    free_text: bool,
}

impl DocumentFeatures {
    fn collect(doc: &Document) -> Self {
        let mut uses = Self::default();
        uses.dictionary(&doc.trailer);
        for obj in doc.objects.values() {
            uses.visit(obj);
        }
        uses
    }

    fn dictionary(&mut self, dict: &Dictionary) {
        self.output_intent |= dict.has(b"DestOutputProfile");
        self.free_text |= object_subtype_is(dict, b"FreeText");
        for (_, value) in dict.iter() {
            self.visit(value);
        }
    }

    fn visit(&mut self, obj: &Object) {
        match obj {
            Object::Array(items) => {
                if let [Object::Name(space), Object::Reference(id)] = items.as_slice() {
                    if space == b"ICCBased" {
                        self.profiles.insert(*id);
                        return;
                    }
                }
                for item in items {
                    self.visit(item);
                }
            }
            Object::Dictionary(dict) => self.dictionary(dict),
            Object::Stream(stream) => self.dictionary(&stream.dict),
            Object::Reference(id) => {
                self.other.insert(*id);
            }
            _ => {}
        }
    }
}

fn rename_pdf_profile(stream: &mut Stream) {
    if stream.dict.get(b"N").and_then(Object::as_i64).ok() != Some(3)
        || stream.dict.iter().any(|(key, _)| {
            !matches!(
                key.as_slice(),
                b"Length" | b"Filter" | b"N" | b"Range" | b"Alternate"
            )
        })
    {
        return;
    }
    if !stream.dict.has(b"Filter") {
        crate::icc::rename(&mut stream.content);
    } else if matches!(
        stream.dict.get(b"Filter").and_then(Object::as_name),
        Ok(b"FlateDecode")
    ) {
        if let Some(bytes) = crate::icc::rename_zlib(&stream.content) {
            stream.set_content(bytes);
        }
    }
}

fn collect_object_metadata(
    id: ObjectId,
    obj: &Object,
    entries: &mut Vec<MetadataEntry>,
    total_bytes: &mut usize,
) {
    match obj {
        Object::Dictionary(dict) => {
            for key in SENSITIVE_DICT_KEYS {
                if dict.has(key) {
                    entries.push(MetadataEntry {
                        category: "PDF".to_string(),
                        name: format!(
                            "Object {} {} contains /{}",
                            id.0,
                            id.1,
                            String::from_utf8_lossy(key)
                        ),
                        value: "[dictionary entry]".to_string(),
                    });
                }
            }
            collect_annotation_metadata(id, dict, entries, total_bytes);
        }
        Object::Stream(stream) => {
            if object_subtype_is(&stream.dict, b"Image") {
                collect_image_metadata(stream, entries, total_bytes);
            }
            if stream.dict.has_type(b"Metadata") || object_subtype_is(&stream.dict, b"XML") {
                entries.push(MetadataEntry {
                    category: "XMP".to_string(),
                    name: format!("Metadata stream {} {}", id.0, id.1),
                    value: format!("{} bytes", stream.content.len()),
                });
                *total_bytes += stream.content.len();
            }
            if stream.dict.has_type(b"EmbeddedFile") {
                entries.push(MetadataEntry {
                    category: ATTACHMENT.to_string(),
                    name: format!("Embedded file stream {} {}", id.0, id.1),
                    value: format!("{} bytes", stream.content.len()),
                });
                *total_bytes += stream.content.len();
            }
        }
        _ => {}
    }
}

// A FreeText annotation is page content. Viewers may regenerate its
// appearance from the plain/rich text, even if an AP stream is present.
fn retained_caption(dict: &Dictionary, key: &[u8]) -> bool {
    matches!(key, b"Contents" | b"RC") && object_subtype_is(dict, b"FreeText")
}

fn collect_annotation_metadata(
    id: ObjectId,
    dict: &Dictionary,
    entries: &mut Vec<MetadataEntry>,
    total_bytes: &mut usize,
) {
    if !is_review_annotation_dict(dict) {
        return;
    }

    for key in ANNOTATION_METADATA_KEYS {
        if retained_caption(dict, key) {
            continue;
        }
        let Ok(value) = dict.get(key) else {
            continue;
        };
        if matches!(value, Object::Reference(_)) {
            continue;
        }
        let value = object_to_string(value);
        if value.is_empty() {
            continue;
        }
        *total_bytes += value.len();
        entries.push(MetadataEntry {
            category: "Annotation".to_string(),
            name: format!("Object {} {} /{}", id.0, id.1, String::from_utf8_lossy(key)),
            value,
        });
    }
}

fn scrub_object(obj: &mut Object) {
    match obj {
        Object::Array(items) => {
            for item in items {
                scrub_object(item);
            }
        }
        Object::Dictionary(dict) => scrub_dictionary(dict),
        Object::Stream(stream) => scrub_dictionary(&mut stream.dict),
        _ => {}
    }
}

fn scrub_dictionary(dict: &mut Dictionary) {
    for key in SENSITIVE_DICT_KEYS {
        dict.remove(key);
    }

    if is_review_annotation_dict(dict) {
        for key in ANNOTATION_METADATA_KEYS {
            if !retained_caption(dict, key) {
                dict.remove(key);
            }
        }
    }

    for (_, value) in dict.iter_mut() {
        scrub_object(value);
    }
}

fn should_delete_object(obj: &Object) -> bool {
    match obj {
        Object::Dictionary(dict) => {
            dict.has_type(b"Metadata")
                || dict.has_type(b"Filespec")
                || object_subtype_is(dict, b"FileAttachment")
        }
        Object::Stream(stream) => {
            stream.dict.has_type(b"Metadata") || stream.dict.has_type(b"EmbeddedFile")
        }
        _ => false,
    }
}

// File specifications and name trees may be direct dictionaries, and an
// attachment stream need not carry a /Type. Walk inline values only. Indirect
// objects are already enumerated by Document, including shared references.
fn has_file_references(doc: &Document) -> bool {
    fn in_dict(dict: &Dictionary) -> bool {
        dict.has_type(b"Filespec")
            || dict.has_type(b"EmbeddedFile")
            || object_subtype_is(dict, b"FileAttachment")
            || dict.has(b"EmbeddedFiles")
            || dict.has(b"AF")
            || dict.has(b"EF")
            || dict.iter().any(|(_, value)| in_object(value))
    }
    fn in_object(obj: &Object) -> bool {
        match obj {
            Object::Dictionary(dict) => in_dict(dict),
            Object::Array(items) => items.iter().any(in_object),
            Object::Stream(stream) => in_dict(&stream.dict),
            _ => false,
        }
    }
    in_dict(&doc.trailer) || doc.objects.values().any(in_object)
}

pub fn extract_metadata(data: &[u8]) -> MetadataInfo {
    let mut entries = Vec::new();
    let mut total_bytes = 0;

    let doc = match Document::load_from(Cursor::new(data)) {
        Ok(doc) => doc,
        Err(_) => {
            return MetadataInfo {
                file_type: "pdf".to_string(),
                metadata_found: entries,
                total_metadata_bytes: 0,
            };
        }
    };

    // Extract from Info dictionary
    if let Ok(info_dict) = doc.trailer.get(b"Info") {
        if let Ok(info_ref) = info_dict.as_reference() {
            if let Ok(info_obj) = doc.get_object(info_ref) {
                if let Ok(dict) = info_obj.as_dict() {
                    for key in &METADATA_KEYS {
                        if let Ok(value) = dict.get(key.as_bytes()) {
                            let value_str = object_to_string(value);
                            if !value_str.is_empty() {
                                entries.push(MetadataEntry {
                                    category: "Info".to_string(),
                                    name: key.to_string(),
                                    value: value_str.clone(),
                                });
                                total_bytes += value_str.len();
                            }
                        }
                    }
                }
            }
        }
    }

    // Check for XMP metadata stream
    if let Ok(catalog) = doc.catalog() {
        if let Ok(metadata_ref) = catalog.get(b"Metadata") {
            if let Some(len) = metadata_stream_len(&doc, metadata_ref) {
                entries.push(MetadataEntry {
                    category: "XMP".to_string(),
                    name: "Catalog XMP Metadata".to_string(),
                    value: format!("{} bytes", len),
                });
                total_bytes += len;
            }
        }
    }

    for (id, obj) in &doc.objects {
        collect_object_metadata(*id, obj, &mut entries, &mut total_bytes);
    }
    let uses = DocumentFeatures::collect(&doc);
    if uses.free_text {
        entries.push(MetadataEntry::limited(
            CAPTION,
            "Free-text captions and their appearance are kept. Check the page and the annotation text in a PDF editor before sharing.",
        ));
    }
    if (uses.output_intent || !uses.profiles.is_empty())
        && !entries.iter().any(|e| e.name == "ICC color profile")
    {
        entries.push(MetadataEntry::preserved_profile());
    }

    for id in drawing_streams(&doc) {
        let Some(Object::Stream(stream)) = doc.objects.get(&id) else {
            note_uninspected_images(&mut entries);
            continue;
        };
        match inline_content(stream) {
            Ok(Some(content)) => {
                for op in content.operations {
                    if let ("BI", [Object::Stream(image)]) =
                        (op.operator.as_str(), op.operands.as_slice())
                    {
                        collect_image_metadata(image, &mut entries, &mut total_bytes);
                    }
                }
            }
            Ok(None) => {}
            Err(()) => note_uninspected_images(&mut entries),
        }
    }

    if !entries.iter().any(|e| e.category == ATTACHMENT) && has_file_references(&doc) {
        entries.push(MetadataEntry {
            category: ATTACHMENT.into(),
            name: "Attached or associated files".into(),
            value: "Cleaning can remove attached files and file references from the copy.".into(),
        });
    }

    // Check for document ID
    if let Ok(id_array) = doc.trailer.get(b"ID") {
        if let Ok(arr) = id_array.as_array() {
            if !arr.is_empty() {
                entries.push(MetadataEntry {
                    category: "ID".to_string(),
                    name: "Document ID".to_string(),
                    value: format!("{} identifiers", arr.len()),
                });
                total_bytes += 32; // Typical ID size
            }
        }
    }

    MetadataInfo {
        file_type: "pdf".to_string(),
        metadata_found: entries,
        total_metadata_bytes: total_bytes,
    }
}

pub fn remove_metadata(data: &[u8], remove_attachments: bool) -> Result<Vec<u8>, String> {
    remove_with_captions(data, remove_attachments, None)
}

pub(super) fn remove_with_captions(
    data: &[u8],
    remove_attachments: bool,
    captions: Option<usize>,
) -> Result<Vec<u8>, String> {
    let mut doc = Document::load_from(Cursor::new(data))
        .map_err(|e| format!("Failed to parse PDF: {}", e))?;

    let has_attachments = has_file_references(&doc);
    if captions.is_some() && remove_attachments && !has_attachments {
        return Err(crate::content::MISMATCH.into());
    }
    if !remove_attachments && has_attachments {
        return Err("Removing PDF attachments and file references requires approval.".into());
    }

    if let Some(expected) = captions {
        if captions::remove(&mut doc)? != expected {
            return Err(crate::content::MISMATCH.into());
        }
    }
    let mut ids_to_delete = BTreeSet::new();

    if let Ok(info_ref) = doc.trailer.get(b"Info") {
        if let Ok(obj_ref) = info_ref.as_reference() {
            ids_to_delete.insert(obj_ref);
        }
    }
    doc.trailer.remove(b"Info");

    doc.trailer.remove(b"ID");
    doc.trailer.remove(b"Prev");
    doc.trailer.remove(b"XRefStm");
    scrub_dictionary(&mut doc.trailer);

    let uses = DocumentFeatures::collect(&doc);
    for id in uses.profiles.difference(&uses.other) {
        if let Some(Object::Stream(stream)) = doc.objects.get_mut(id) {
            rename_pdf_profile(stream);
        }
    }
    let drawings = drawing_streams(&doc);
    for (id, obj) in &mut doc.objects {
        scrub_object(obj);
        if let Object::Stream(stream) = obj {
            if object_subtype_is(&stream.dict, b"Image") {
                clean_photo(stream)?;
            } else if drawings.contains(id) {
                clean_inline_photos(stream)?;
            }
        }
        if should_delete_object(obj) {
            ids_to_delete.insert(*id);
        }
    }

    for id in ids_to_delete {
        doc.delete_object(id);
    }

    doc.prune_objects();
    if remove_attachments && has_file_references(&doc) {
        return Err(
            "Could not remove all PDF file references. Save a copy without attachments first."
                .into(),
        );
    }
    doc.renumber_objects();

    let mut output = Vec::new();
    doc.save_to(&mut output)
        .map_err(|e| format!("Failed to save PDF: {}", e))?;

    Ok(output)
}

pub fn validate(data: &[u8]) -> Result<(), String> {
    Document::load_from(Cursor::new(data))
        .map(|_| ())
        .map_err(|e| format!("Failed to parse PDF: {}", e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{dictionary, Stream};

    #[test]
    fn test_object_to_string() {
        assert_eq!(object_to_string(&Object::Integer(42)), "42");
        assert_eq!(object_to_string(&Object::Boolean(true)), "true");
    }

    fn doc_with_metadata() -> Vec<u8> {
        let mut doc = Document::with_version("1.4");
        let catalog_id = doc.new_object_id();
        let pages_id = doc.new_object_id();
        let page_id = doc.new_object_id();
        let catalog_metadata_id = doc.new_object_id();
        let page_metadata_id = doc.new_object_id();
        let info_id = doc.new_object_id();
        let embedded_id = doc.new_object_id();
        let filespec_id = doc.new_object_id();

        doc.objects.insert(
            catalog_metadata_id,
            Object::Stream(Stream::new(
                dictionary! {
                    "Type" => "Metadata",
                    "Subtype" => "XML",
                },
                b"SECRET_CATALOG_XMP".to_vec(),
            )),
        );
        doc.objects.insert(
            page_metadata_id,
            Object::Stream(Stream::new(
                dictionary! {
                    "Type" => "Metadata",
                    "Subtype" => "XML",
                },
                b"SECRET_PAGE_XMP".to_vec(),
            )),
        );
        doc.objects.insert(
            embedded_id,
            Object::Stream(Stream::new(
                dictionary! {
                    "Type" => "EmbeddedFile",
                },
                b"SECRET_ATTACHMENT".to_vec(),
            )),
        );
        doc.objects.insert(
            filespec_id,
            dictionary! {
                "Type" => "Filespec",
                "F" => Object::string_literal("private.txt"),
                "EF" => dictionary! {
                    "F" => embedded_id,
                },
            }
            .into(),
        );
        doc.objects.insert(
            info_id,
            dictionary! {
                "Author" => Object::string_literal("Alice"),
                "Creator" => Object::string_literal("Secret App"),
            }
            .into(),
        );
        doc.objects.insert(
            page_id,
            dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "Metadata" => page_metadata_id,
                "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
            }
            .into(),
        );
        doc.objects.insert(
            pages_id,
            dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }
            .into(),
        );
        doc.objects.insert(
            catalog_id,
            dictionary! {
                "Type" => "Catalog",
                "Pages" => pages_id,
                "Metadata" => catalog_metadata_id,
                "Names" => dictionary! {
                    "EmbeddedFiles" => dictionary! {
                        "Names" => vec![Object::string_literal("private.txt"), filespec_id.into()],
                    },
                },
            }
            .into(),
        );
        doc.trailer.set("Root", catalog_id);
        doc.trailer.set("Info", info_id);
        doc.trailer.set(
            "ID",
            vec![
                Object::string_literal("SECRET_ID_ONE"),
                Object::string_literal("SECRET_ID_TWO"),
            ],
        );

        let mut input = Vec::new();
        doc.save_to(&mut input).unwrap();
        input
    }

    fn doc_with_annotation_metadata() -> Vec<u8> {
        let mut doc = Document::with_version("1.4");
        let catalog_id = doc.new_object_id();
        let pages_id = doc.new_object_id();
        let page_id = doc.new_object_id();
        let annotation_id = doc.new_object_id();
        let popup_id = doc.new_object_id();
        let widget_id = doc.new_object_id();

        doc.objects.insert(
            annotation_id,
            dictionary! {
                "Subtype" => "Text",
                "Rect" => vec![10.into(), 10.into(), 20.into(), 20.into()],
                "T" => Object::string_literal("Alice Reviewer"),
                "M" => Object::string_literal("D:20260530101010-07'00'"),
                "Contents" => Object::string_literal("Private annotation text"),
                "RC" => Object::string_literal("<body>Rich private annotation</body>"),
                "Subj" => Object::string_literal("Private annotation subject"),
                "CreationDate" => Object::string_literal("D:20260530090000-07'00'"),
                "NM" => Object::string_literal("annotation-secret-id"),
                "Popup" => popup_id,
            }
            .into(),
        );
        doc.objects.insert(
            popup_id,
            dictionary! {
                "Type" => "Annot",
                "Subtype" => "Popup",
                "Parent" => annotation_id,
                "Contents" => Object::string_literal("Popup private note"),
                "M" => Object::string_literal("D:20260530101111-07'00'"),
            }
            .into(),
        );
        doc.objects.insert(
            widget_id,
            dictionary! {
                "Type" => "Annot",
                "Subtype" => "Widget",
                "Rect" => vec![30.into(), 30.into(), 80.into(), 45.into()],
                "T" => Object::string_literal("Preserved form field name"),
            }
            .into(),
        );
        doc.objects.insert(
            page_id,
            dictionary! {
                "Type" => "Page",
                "Parent" => pages_id,
                "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
                "Annots" => vec![annotation_id.into(), popup_id.into(), widget_id.into()],
            }
            .into(),
        );
        doc.objects.insert(
            pages_id,
            dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }
            .into(),
        );
        doc.objects.insert(
            catalog_id,
            dictionary! {
                "Type" => "Catalog",
                "Pages" => pages_id,
            }
            .into(),
        );
        doc.trailer.set("Root", catalog_id);

        let mut input = Vec::new();
        doc.save_to(&mut input).unwrap();
        input
    }

    #[test]
    fn test_extract_metadata_finds_nested_pdf_metadata() {
        let input = doc_with_metadata();
        let info = extract_metadata(&input);

        assert!(info.metadata_found.iter().any(|entry| entry
            .value
            .contains("SECRET_CATALOG_XMP".len().to_string().as_str())
            || entry.name.contains("Metadata stream")));
        assert!(info
            .metadata_found
            .iter()
            .any(|entry| entry.category == "Info" && entry.name == "Author"));
        assert!(info
            .metadata_found
            .iter()
            .any(|entry| entry.category == "Attachment"));
        assert!(info
            .metadata_found
            .iter()
            .any(|entry| entry.category == "ID"));
    }

    #[test]
    fn test_remove_metadata_drops_xmp_info_ids_and_attachment_bytes() {
        let input = doc_with_metadata();
        assert_eq!(
            crate::required_change(&extract_metadata(&input)).as_deref(),
            Some(crate::REMOVE_ATTACHMENTS)
        );
        assert!(crate::remove_metadata_bytes(&input)
            .unwrap_err()
            .contains("approval"));
        assert!(crate::clean_detected_file(&input, "pdf", crate::ACCEPT_REVISIONS).is_err());
        let cleaned = crate::clean_detected_file(&input, "pdf", crate::REMOVE_ATTACHMENTS).unwrap();
        let cleaned_text = String::from_utf8_lossy(&cleaned);

        for secret in [
            "SECRET_CATALOG_XMP",
            "SECRET_PAGE_XMP",
            "SECRET_ATTACHMENT",
            "SECRET_ID_ONE",
            "Secret App",
            "Alice",
        ] {
            assert!(
                !cleaned_text.contains(secret),
                "cleaned PDF still contains {secret}"
            );
        }

        let cleaned_info = extract_metadata(&cleaned);
        assert!(cleaned_info.metadata_found.is_empty());
    }

    #[test]
    fn test_remove_metadata_strips_pdf_annotation_author_dates_and_contents() {
        let input = doc_with_annotation_metadata();
        let info = extract_metadata(&input);
        assert!(info
            .metadata_found
            .iter()
            .any(|entry| entry.category == "Annotation" && entry.value.contains("Alice Reviewer")));
        assert!(info
            .metadata_found
            .iter()
            .any(|entry| entry.category == "Annotation"
                && entry.value.contains("Private annotation text")));
        assert!(!info
            .metadata_found
            .iter()
            .any(|entry| entry.category == "Annotation" && entry.value.starts_with("Ref(")));

        let cleaned = remove_metadata(&input, false).unwrap();
        let cleaned_text = String::from_utf8_lossy(&cleaned);

        for secret in [
            "Alice Reviewer",
            "D:20260530101010",
            "Private annotation text",
            "Rich private annotation",
            "Private annotation subject",
            "annotation-secret-id",
            "Popup private note",
        ] {
            assert!(
                !cleaned_text.contains(secret),
                "cleaned PDF still contains {secret}"
            );
        }

        assert!(cleaned_text.contains("Preserved form field name"));

        let cleaned_info = extract_metadata(&cleaned);
        assert!(
            cleaned_info.metadata_found.is_empty(),
            "remaining metadata: {:?}",
            cleaned_info.metadata_found
        );
    }

    #[test]
    fn removes_camera_metadata_from_direct_and_wrapped_pdf_photos() {
        let input = include_bytes!("../tests/fixtures/real-device/apple-imageio-gps.jpg");
        let expected = crate::jpeg::remove_metadata(input).unwrap();
        assert!(input.windows(15).any(|s| s == b"FIXTURESERIAL01"));
        for wrapped in [false, true] {
            let mut doc = Document::load_mem(&doc_with_metadata()).unwrap();
            let page = *doc.get_pages().values().next().unwrap();
            let (filter, bytes) = if wrapped {
                use std::fmt::Write;
                let mut hex = String::new();
                for byte in input {
                    write!(hex, "{byte:02X}").unwrap();
                }
                hex.push('>');
                (
                    Object::Array(vec!["ASCIIHexDecode".into(), "DCTDecode".into()]),
                    hex.into_bytes(),
                )
            } else {
                (Object::from("DCTDecode"), input.to_vec())
            };
            let image = doc.add_object(Stream::new(
                dictionary! {
                    "Type" => "XObject", "Subtype" => "Image", "ColorSpace" => "DeviceRGB",
                    "Width" => 32, "Height" => 24, "BitsPerComponent" => 8, "Filter" => filter,
                },
                bytes,
            ));
            doc.get_object_mut(page)
                .unwrap()
                .as_dict_mut()
                .unwrap()
                .set(
                    "Resources",
                    dictionary! { "XObject" => dictionary! { "Photo" => image } },
                );
            let mut pdf = Vec::new();
            doc.save_to(&mut pdf).unwrap();
            assert!(extract_metadata(&pdf)
                .metadata_found
                .iter()
                .any(|e| e.category.starts_with("PDF image /")));
            let result = remove_metadata(&pdf, true).unwrap();
            let parsed = Document::load_mem(&result).unwrap();
            let photo = parsed
                .objects
                .values()
                .filter_map(|o| o.as_stream().ok())
                .find(|s| object_subtype_is(&s.dict, b"Image"))
                .unwrap();
            assert_eq!(photo.filters().unwrap(), vec![b"DCTDecode".as_slice()]);
            assert_eq!(photo.content, expected);
            assert!(!photo.content.windows(15).any(|s| s == b"FIXTURESERIAL01"));
            assert!(extract_metadata(&result).metadata_found.is_empty());
        }
    }

    #[test]
    fn cleans_repeated_inline_photos_and_keeps_drawing_commands() {
        let jpg = include_bytes!("../tests/fixtures/real-device/apple-imageio-gps.jpg");
        let mut doc = Document::load_mem(&doc_with_annotation_metadata()).unwrap();
        let page = *doc.get_pages().values().next().unwrap();
        let mut drawing = b"q 32 0 0 24 4 8 cm\n".to_vec();
        for _ in 0..2 {
            drawing.extend_from_slice(b"BI /W 32 /H 24 /BPC 8 /CS /RGB /F /DCT ID\n");
            drawing.extend_from_slice(jpg);
            drawing.extend_from_slice(b"\nEI\n");
        }
        drawing.extend_from_slice(b"Q\nBT (Keep BI here as text) Tj ET");
        let mut stream = Stream::new(Dictionary::new(), drawing);
        stream.compress().unwrap();
        let id = doc.add_object(stream);
        doc.get_object_mut(page)
            .unwrap()
            .as_dict_mut()
            .unwrap()
            .set("Contents", id);
        let mut input = Vec::new();
        doc.save_to(&mut input).unwrap();
        assert!(extract_metadata(&input)
            .metadata_found
            .iter()
            .any(|e| e.category.starts_with("PDF image /")));
        let copy = remove_metadata(&input, false).unwrap();
        let doc = Document::load_mem(&copy).unwrap();
        let page = *doc.get_pages().values().next().unwrap();
        let data = doc.get_page_content_with_limit(page, 1 << 20).unwrap();
        let ops = Content::decode_strict(&data).unwrap().operations;
        assert_eq!(
            ops.iter()
                .map(|op| op.operator.as_str())
                .collect::<Vec<_>>(),
            ["q", "cm", "BI", "BI", "Q", "BT", "Tj", "ET"]
        );
        assert_eq!(
            ops[6].operands[0].as_str().unwrap(),
            b"Keep BI here as text"
        );
        let expected = crate::jpeg::remove_metadata(jpg).unwrap();
        for op in &ops[2..4] {
            assert_eq!(op.operands[0].as_stream().unwrap().content, expected);
        }
        assert_eq!(remove_metadata(&copy, false).unwrap(), copy);
    }

    #[test]
    fn preserves_dct_color_transform_when_decoding_a_wrapper() {
        use std::fmt::Write;
        let jpg = include_bytes!("../tests/fixtures/real-device/apple-imageio-gps.jpg");
        let mut hex = String::new();
        for byte in jpg {
            write!(hex, "{byte:02X}").unwrap();
        }
        hex.push('>');
        let params = Object::Dictionary(dictionary! { "ColorTransform" => 1 });
        let mut image = Stream::new(
            dictionary! {
                "Filter" => vec!["ASCIIHexDecode".into(), "DCTDecode".into()],
                "DecodeParms" => vec![Object::Null, params.clone()],
            },
            hex.into_bytes(),
        );
        assert!(clean_photo(&mut image).unwrap());
        assert_eq!(image.filters().unwrap(), vec![b"DCTDecode".as_slice()]);
        assert_eq!(image.dict.get(b"DecodeParms").unwrap(), &params);
        assert_eq!(image.content, crate::jpeg::remove_metadata(jpg).unwrap());
    }

    #[test]
    fn unknown_inline_formats_never_discard_page_contents() {
        let bytes = b"q BI /W 1 /H 1 /F /Unknown ID retained data EI Q".to_vec();
        let mut stream = Stream::new(Dictionary::new(), bytes.clone());
        assert!(inline_content(&stream).is_err());
        clean_inline_photos(&mut stream).unwrap();
        assert_eq!(stream.content, bytes);
    }

    #[test]
    fn uninspected_images_get_one_review_notice() {
        let image = Stream::new(
            dictionary! { "Subtype" => "Image", "Filter" => "JPXDecode" },
            vec![0; 10],
        );
        let mut entries = Vec::new();
        let mut bytes = 0;
        for _ in 0..2 {
            collect_image_metadata(&image, &mut entries, &mut bytes);
        }
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].category, "Limited verification");
        assert_eq!(bytes, 0);
    }

    #[test]
    fn preserves_editable_free_text_with_or_without_a_cached_appearance() {
        for cached in [false, true] {
            let mut doc = Document::load_mem(&doc_with_annotation_metadata()).unwrap();
            let mut caption = dictionary! {
                "Type" => "Annot", "Subtype" => "FreeText",
                "T" => Object::string_literal("Private reviewer"),
                "M" => Object::string_literal("D:20250601"),
                "RC" => Object::string_literal("<body>Caption</body>"),
                "Contents" => Object::string_literal("Caption"),
            };
            if cached {
                caption.set(
                    "AP",
                    dictionary! { "N" => Object::string_literal("Caption") },
                );
            }
            let page = *doc.get_pages().values().next().unwrap();
            doc.get_dictionary_mut(page)
                .unwrap()
                .set("Annots", vec![Object::Dictionary(caption)]);
            let mut bytes = Vec::new();
            doc.save_to(&mut bytes).unwrap();
            let output = remove_metadata(&bytes, false).unwrap();
            let fields = extract_metadata(&output).metadata_found;
            assert!(fields.iter().any(
                |e| e.name == "Visible PDF annotation" && e.category == "Limited verification"
            ));
            let doc = Document::load_mem(&output).unwrap();
            let page = *doc.get_pages().values().next().unwrap();
            let d = doc
                .get_dictionary(page)
                .unwrap()
                .get(b"Annots")
                .unwrap()
                .as_array()
                .unwrap()[0]
                .as_dict()
                .unwrap();
            assert_eq!(d.get(b"Contents").unwrap().as_str().unwrap(), b"Caption");
            assert_eq!(
                d.get(b"RC").unwrap().as_str().unwrap(),
                b"<body>Caption</body>"
            );
            assert_eq!(d.has(b"AP"), cached);
            assert!(!d.has(b"T") && !d.has(b"M"));
        }
    }

    #[test]
    fn caption_removal_disposes_of_appearance_and_preview_but_keeps_page_and_link() {
        let mut doc = Document::load_mem(&doc_with_annotation_metadata()).unwrap();
        let page = doc.page_iter().next().unwrap();
        let body = doc.add_object(Stream::new(
            dictionary! {},
            b"BT (Page words) Tj ET".to_vec(),
        ));
        let ap = doc.add_object(Stream::new(
            dictionary! {"Subtype"=>"Form"},
            b"BT (Painted label) Tj ET".to_vec(),
        ));
        let thumb = doc.add_object(Stream::new(dictionary! {}, b"Stale preview".to_vec()));
        let label = doc.add_object(dictionary! {
            "Type" => "Annot", "Subtype" => "FreeText",
            "Contents" => Object::string_literal("Editable text"),
            "RC" => Object::string_literal("Rich label"),
            "AP" => dictionary! {"N"=>ap}
        });
        let link = doc.add_object(dictionary! {"Type"=>"Annot","Subtype"=>"Link"});
        let list = doc.add_object(Object::Array(vec![label.into(), link.into()]));
        let dict = doc.get_dictionary_mut(page).unwrap();
        dict.set("Annots", list);
        dict.set("Thumb", thumb);
        dict.set("Contents", body);
        let mut data = Vec::new();
        doc.save_to(&mut data).unwrap();
        assert_eq!(caption_count(&data), Ok(1));
        assert!(remove_with_captions(&data, false, Some(2)).is_err());
        assert!(remove_with_captions(&data, true, Some(1)).is_err());
        let ordinary = remove_metadata(&data, false).unwrap();
        assert_eq!(caption_count(&ordinary), Ok(1));
        let out = remove_with_captions(&data, false, Some(1)).unwrap();
        let after = Document::load_mem(&out).unwrap();
        // The writer renumbers objects. Follow the exported page references.
        let page = after.page_iter().next().unwrap();
        let dict = after.get_dictionary(page).unwrap();
        let links = dict.get(b"Annots").unwrap().as_array().unwrap();
        assert_eq!(links.len(), 1);
        assert!(object_subtype_is(
            after
                .get_dictionary(links[0].as_reference().unwrap())
                .unwrap(),
            b"Link"
        ));
        assert_eq!(
            after.get_page_content(page),
            doc.get_page_content(doc.page_iter().next().unwrap())
        );
        assert!(!dict.has(b"Thumb"));
        for deleted in [
            "Editable text",
            "Rich label",
            "Painted label",
            "Stale preview",
        ] {
            assert!(!String::from_utf8_lossy(&out).contains(deleted));
        }
        assert!(!DocumentFeatures::collect(&after).free_text);
        for (field, target) in [("IRT", label), ("AP", ap)] {
            let mut other = doc.clone();
            other.get_dictionary_mut(link).unwrap().set(field, target);
            let mut data = Vec::new();
            other.save_to(&mut data).unwrap();
            assert!(caption_count(&data).is_err());
            assert!(remove_with_captions(&data, false, Some(1)).is_err());
        }
    }

    #[test]
    fn handles_direct_and_compressed_iccbased_profiles_but_skips_other_references() {
        use crate::icc::tests::{expected, zlib, SAMPLE};
        for compressed in [false, true] {
            for shared in [false, true] {
                let mut doc = Document::load_mem(&doc_with_annotation_metadata()).unwrap();
                let mut dict = dictionary! {"N"=>3};
                let original = if compressed {
                    dict.set("Filter", "FlateDecode");
                    zlib(SAMPLE)
                } else {
                    SAMPLE.to_vec()
                };
                let id = doc.add_object(Stream::new(dict, original.clone()));
                let page = *doc.get_pages().values().next().unwrap();
                let page = doc.get_dictionary_mut(page).unwrap();
                page.set("Resources",dictionary!{"ColorSpace"=>dictionary!{"MySpace"=>vec![Object::Name(b"ICCBased".to_vec()),id.into()]}});
                if shared {
                    page.set("DestOutputProfile", id);
                }
                let mut bytes = Vec::new();
                doc.save_to(&mut bytes).unwrap();
                let output = remove_metadata(&bytes, false).unwrap();
                assert!(extract_metadata(&output)
                    .metadata_found
                    .iter()
                    .any(|e| e.name == "ICC color profile"));
                let after = Document::load_mem(&output).unwrap();
                let profile = after
                    .objects
                    .values()
                    .filter_map(|o| o.as_stream().ok())
                    .find(|s| s.dict.has(b"N"))
                    .unwrap();
                let want = if shared {
                    original
                } else if compressed {
                    zlib(&expected())
                } else {
                    expected()
                };
                assert_eq!(profile.content, want);
            }
        }
    }
}
