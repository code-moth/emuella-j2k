// SPDX-License-Identifier: Apache-2.0
//! Decodes each file named and writes its samples, as `decode` gives them, to `<file>.raw`
//! beside an output folder, so another decoder's output can be compared with them.
//!
//! ```sh
//! cargo run --release -p emuella-j2k --example decode_dump -- <out folder> <file>...
//! ```

use emuella_j2k::{DecodeOptions, ImageData, decode};

fn main() {
    let mut args = std::env::args().skip(1);
    let out = std::path::PathBuf::from(args.next().expect("an output folder"));
    std::fs::create_dir_all(&out).unwrap();
    for file in args {
        let name = std::path::Path::new(&file)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let bytes = std::fs::read(&file).unwrap();
        match decode(&bytes, &DecodeOptions::default()) {
            Ok(image) => {
                let data = match image.data {
                    ImageData::Planes(planes) => planes.concat(),
                    ImageData::Interleaved(samples) => samples,
                };
                std::fs::write(out.join(format!("{name}.raw")), data).unwrap();
                println!("{name} ok");
            }
            Err(e) => println!("{name} refused: {e:?}"),
        }
    }
}
