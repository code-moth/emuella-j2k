// SPDX-License-Identifier: Apache-2.0
//! Lists a Motion JPEG 2000 file's frames and writes each, decoded, to `<out>/<n>.ppm` (or
//! `.pgm` for one component), 8 bits a sample:
//!
//! ```sh
//! cargo run --release -p emuella-j2k-engine --example mj2_dump -- <out> <file.mj2>
//! ```

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (out, file) = (&args[0], &args[1]);
    std::fs::create_dir_all(out).unwrap();
    let bytes = std::fs::read(file).unwrap();
    let mj2 = emuella_j2k_engine::mj2_frames(&bytes).unwrap();
    println!(
        "{}x{}, {} frames, timescale {}",
        mj2.width,
        mj2.height,
        mj2.frames.len(),
        mj2.timescale
    );
    for (n, frame) in mj2.frames.iter().enumerate() {
        let stream = emuella_j2k_engine::parse(frame.codestream).unwrap();
        let planes = emuella_j2k_engine::decode(&stream, &Default::default()).unwrap();
        let planes = emuella_j2k_engine::apply_jp2(planes, &mj2.info).unwrap();
        let (w, h) = (planes[0].width as usize, planes[0].height as usize);
        let comps = if planes.len() >= 3 { 3 } else { 1 };
        let mut image =
            format!("{}\n{w} {h}\n255\n", if comps == 3 { "P6" } else { "P5" }).into_bytes();
        for i in 0..w * h {
            for p in &planes[..comps] {
                let shift = p.precision.saturating_sub(8);
                image.push((p.data[i] >> shift).clamp(0, 255) as u8);
            }
        }
        let ext = if comps == 3 { "ppm" } else { "pgm" };
        std::fs::write(format!("{out}/{n:04}.{ext}"), image).unwrap();
        println!(
            "frame {n}: time {} duration {} {} bytes{}",
            frame.time,
            frame.duration,
            frame.codestream.len(),
            if frame.second_field.is_some() {
                ", two fields"
            } else {
                ""
            }
        );
    }
}
