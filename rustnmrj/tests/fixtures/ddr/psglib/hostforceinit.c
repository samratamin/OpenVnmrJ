// SPDX-License-Identifier: Apache-2.0
#include "standard.h"

void pulsesequence(void)
{
    initval(1.4, v3);
    F_initval(2.75, v1);
    F_initval(-1.75, v2);
    F_initval(2147483649.0, v5);

    status(A);
    delay(d1);
    loop(v1, v4);
        decpulse(8e-6, one);
        delay(16e-6);
    endloop(v4);
    decshapedpulse("MRExcite", 48e-6, v3, rof1, rof2);
    shapedpulse("MRExcite", 64e-6, oph, rof1, rof2);
    delay(17e-6);
    F_initval(2.75, v3);
    simshapedpulse("MRExcite", "MRExcite", 64e-6, 48e-6, v3, two, rof1, rof2);
    status(C);
}
