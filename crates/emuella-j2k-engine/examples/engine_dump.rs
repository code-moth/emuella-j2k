// SPDX-License-Identifier: Apache-2.0
//! Decodes each file named, whole, and writes its components to `<out>/<file>.planes`: a line
//! `width height precision signed` for each component, a blank line, then every component's
//! samples as little-endian `i32`, one after the other. `--reduce n` discards n levels,
//! `--layers n` decodes n quality layers, `--area x0,y0,x1,y1` decodes that area alone, and
//! `--jp2` applies a JP2 file's palette and channel definitions.
//!
//! ```sh
//! cargo run --release -p emuella-j2k-engine --example engine_dump -- <out> <file>...
//! ```

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut take = |flag: &str| -> Option<String> {
        let i = args.iter().position(|a| a == flag)?;
        let v = args[i + 1].clone();
        args.drain(i..i + 2);
        Some(v)
    };
    let reduce = take("--reduce").map_or(0, |v| v.parse().expect("a number"));
    let layers = take("--layers").map(|v| v.parse().expect("a number"));
    let area = take("--area").map(|v| {
        let n: Vec<u32> = v.split(',').map(|x| x.parse().expect("a number")).collect();
        (n[0], n[1], n[2], n[3])
    });
    let jp2 = args
        .iter()
        .position(|a| a == "--jp2")
        .map(|i| args.remove(i))
        .is_some();
    let out = std::path::PathBuf::from(&args[0]);
    std::fs::create_dir_all(&out).unwrap();
    for file in &args[1..] {
        let name = std::path::Path::new(file)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let bytes = std::fs::read(file).unwrap();
        let result = emuella_j2k_engine::codestream_of(&bytes)
            .and_then(|(cs, info)| emuella_j2k_engine::parse(cs).map(|c| (c, info)))
            .and_then(|(c, info)| {
                let planes = emuella_j2k_engine::decode(
                    &c,
                    &emuella_j2k_engine::DecodeParams {
                        reduce,
                        layers,
                        area,
                        ..Default::default()
                    },
                )?;
                match info {
                    Some(info) if jp2 => emuella_j2k_engine::apply_jp2(planes, &info),
                    _ => Ok(planes),
                }
            });
        match result {
            Ok(planes) => {
                let mut text = String::new();
                let mut data = Vec::new();
                for p in &planes {
                    text += &format!(
                        "{} {} {} {}\n",
                        p.width,
                        p.height,
                        p.precision,
                        u8::from(p.signed)
                    );
                    data.extend(p.data.iter().flat_map(|v| v.to_le_bytes()));
                }
                text += "\n";
                let mut all = text.into_bytes();
                all.extend(data);
                std::fs::write(out.join(format!("{name}.planes")), all).unwrap();
                println!("{name} ok");
            }
            Err(e) => println!("{name} refused: {e}"),
        }
    }
}
