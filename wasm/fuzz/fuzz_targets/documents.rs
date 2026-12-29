#![no_main]

use libfuzzer_sys::fuzz_target;
use metadata_remover::fuzzing::{build_document, exercise};

fuzz_target!(|input: &[u8]| {
    if let Some(data) = build_document(input) {
        exercise(&data);
    }
});
