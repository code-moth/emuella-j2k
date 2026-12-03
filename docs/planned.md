# Planned

Features the encoder does not have yet. Each one is something
[Pillow's JPEG 2000 plugin](https://pillow.readthedocs.io/en/stable/handbook/image-file-formats.html#jpeg-2000)
(through OpenJPEG) can write and Emuella cannot. All three need encoder work, not
only new options in the bindings.

## Digital-cinema profiles

Pillow's `cinema_mode` writes the 2K profile at 24 or 48 frames per second and
the 4K profile at 24. The image must match 2048×1080 (2K) or 4096×2160 (4K) on
at least one side.

Today the encoder sets only the HT and Part 2 bits of the SIZ profile (`Rsiz`),
never the cinema ones. A cinema mode would set those bits and enforce what the
profile requires of the codestream, including the image size, tiling, code-block
size, progression order and rate limits.

## Writing PLT markers

Pillow's `plt=True` writes PLT (packet length) marker segments, which needs
OpenJPEG 2.4.0 or newer. PLT lists the length of each packet in a tile-part so a
reader can find a packet without decoding the ones before it.

Today the encoder writes TLM (tile-part lengths) but never PLT, and the decoder
skips PLT segments when it reads them. Writing PLT would be an encode option
alongside `tlm`.

## JP2 files labelled CMYK or YCbCr

Pillow can write JP2 files whose colour specification says CMYK or YCbCr (sYCC);
CMYK needs OpenJPEG 2.5.3 or newer.

Today the JP2 and JPH writers label a file grey or sRGB by its component count,
or with an ICC profile. Writing these two would add the enumerated colour spaces
CMYK (12) and sYCC (18) to the JP2 writer.

Until then there is a workaround: `jpx_write` takes any enumerated colour space,
so a JPX file can already be labelled CMYK or sYCC. Python's
`decode(to_srgb=True)` already converts sYCC to sRGB on reading.
