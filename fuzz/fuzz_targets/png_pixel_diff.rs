#![no_main]

use libfuzzer_sys::fuzz_target;
use pnjet_fuzz::{Mode, exercise};

fuzz_target!(|data: &[u8]| exercise(data, Mode::Differential));
