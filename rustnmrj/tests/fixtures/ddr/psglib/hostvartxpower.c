// SPDX-License-Identifier: Apache-2.0

#include <standard.h>

void pulsesequence(void)
{
    int levels[] = {1460, 1800, 2040, 1870};
    int low[] = {370, 480, 390, 430};

    status(A);
    delay(d1);
    initval(4.0, v1);
    settable(t1, 4, levels);
    settable(t2, 4, low);
    vdecpwrfstepsize(8.0);
    status(B);
    loop(v1, v2);
        getelem(t1, v2, v3);
        getelem(t2, v2, v4);
        vobspwrf(v3);
        vdecpwrf(v4);
        rgpulse(3.25e-6, two, 0, 0);
        decrgpulse(4.0e-6, one, 0, 0);
        delay(38.0e-6);
    endloop(v2);
    status(C);
}
