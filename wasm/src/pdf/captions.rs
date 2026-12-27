//! A caption can be painted by an appearance stream even if /Contents is empty.
//! Unlink the entire FreeText annotation. Do not edit the underlying page.
use super::{object_subtype_is, DocumentFeatures};
use crate::content::Check;
use lopdf::{Dictionary, Document, Object, ObjectId};
use std::collections::BTreeSet;

const MANUAL: &str = "These PDF captions have shared data, replies or unusual references. Edit them in a PDF editor.";

pub(crate) fn caption_count(data: &[u8]) -> Check<usize> {
    let mut doc = Document::load_mem(data).map_err(|_| MANUAL)?;
    remove(&mut doc)
}

// Do not remove a caption whose display or text is also referenced by a
// retained object. Fonts and resources inside an appearance can be shared.
fn private_objects(doc: &Document, dict: &Dictionary, ids: &mut BTreeSet<ObjectId>) -> Check<()> {
    if [
        b"Popup".as_slice(),
        b"IRT",
        b"Parent",
        b"StructParent",
        b"AA",
        b"A",
    ]
    .iter()
    .any(|k| dict.has(k))
    {
        return Err(MANUAL);
    }
    for key in [b"Contents".as_slice(), b"RC", b"AP"] {
        let Ok(value) = dict.get(key) else { continue };
        let (id, target) = doc.dereference(value).map_err(|_| MANUAL)?;
        if let Some(id) = id {
            ids.insert(id);
        }
        if key == b"AP" {
            for (_, state) in target.as_dict().map_err(|_| MANUAL)?.iter() {
                let (id, appearance) = doc.dereference(state).map_err(|_| MANUAL)?;
                if !matches!(appearance, Object::Stream(_)) {
                    return Err(MANUAL);
                }
                if let Some(id) = id {
                    ids.insert(id);
                }
            }
        }
    }
    Ok(())
}

pub(super) fn remove(doc: &mut Document) -> Check<usize> {
    let mut discard = BTreeSet::new();
    let mut count = 0;
    for page in doc.page_iter().collect::<Vec<_>>() {
        let dictionary = doc.get_dictionary(page).map_err(|_| MANUAL)?;
        let Ok(list) = dictionary.get(b"Annots") else {
            continue;
        };
        let (array_id, array) = doc.dereference(list).map_err(|_| MANUAL)?;
        let mut kept = Vec::new();
        let annotations = array.as_array().map_err(|_| MANUAL)?;
        for reference in annotations {
            let (id, object) = doc.dereference(reference).map_err(|_| MANUAL)?;
            let annot = object.as_dict().map_err(|_| MANUAL)?;
            if object_subtype_is(annot, b"FreeText") {
                private_objects(doc, annot, &mut discard)?;
                if let Some(id) = id {
                    discard.insert(id);
                }
                count += 1;
            } else {
                kept.push(reference.clone());
            }
        }
        if kept.len() == annotations.len() {
            continue;
        }
        if let Some(id) = array_id {
            if !discard.insert(id) {
                return Err(MANUAL);
            }
        }
        if let Ok(Object::Reference(id)) = dictionary.get(b"Thumb") {
            discard.insert(*id);
        }
        let page = doc.get_dictionary_mut(page).map_err(|_| MANUAL)?;
        page.remove(b"Thumb");
        if kept.is_empty() {
            page.remove(b"Annots");
        } else {
            page.set("Annots", kept);
        }
    }
    doc.prune_objects();
    if count == 0
        || discard.iter().any(|id| doc.objects.contains_key(id))
        || DocumentFeatures::collect(doc).free_text
    {
        return Err(MANUAL);
    }
    Ok(count)
}
