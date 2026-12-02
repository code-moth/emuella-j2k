/* SPDX-License-Identifier: Apache-2.0 */
/* The header from C++: its declarations inside extern "C", linked and called. */
#include "emuella_j2k.h"

#include <cstdio>

int main()
{
    ej2k_decode_options options;
    if (ej2k_decode_options_init(&options, sizeof options) != EJ2K_OK)
        return 1;
    if (ej2k_abi_version() != EMUELLA_J2K_ABI_VERSION)
        return 1;
    std::printf("emuella-j2k %s: C++ header check passed\n", ej2k_version());
    return 0;
}
