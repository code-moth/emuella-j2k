#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# Fetches the decoder conformance data into a folder (default: ./conformance-data) by shallow,
# sparse git clones, for crates/emuella-j2k/tests/conformance.rs:
#
#   <folder>/openjpeg-data           ITU-T T.803 | ISO/IEC 15444-4 codestreams and reference
#                                    decodes, from the OpenJPEG data repository (about 150 MB)
#   <folder>/jp2k_test_codestreams   HTJ2K codestreams and references from OpenJPH's author
#                                    (about 90 MB)
#
# Then: EMUELLA_CONFORMANCE_DATA=<folder> cargo test --release -p emuella-j2k --test conformance
#
# The data stays outside the repository; its own licence terms apply (see each COPYRIGHT or
# LICENSE file). Already fetched sets are left as they are.
set -eu

dir=${1:-conformance-data}
mkdir -p "$dir"

if [ ! -d "$dir/openjpeg-data" ]; then
  git clone --depth 1 --filter=blob:none --sparse \
    https://github.com/uclouvain/openjpeg-data "$dir/openjpeg-data"
  git -C "$dir/openjpeg-data" sparse-checkout set input/conformance baseline/conformance
fi

if [ ! -d "$dir/jp2k_test_codestreams" ]; then
  git clone --depth 1 --filter=blob:none \
    https://github.com/aous72/jp2k_test_codestreams "$dir/jp2k_test_codestreams"
fi

echo "EMUELLA_CONFORMANCE_DATA=$(cd "$dir" && pwd)"
