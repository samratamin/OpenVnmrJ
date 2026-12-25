// SPDX-License-Identifier: Apache-2.0

#include <standard.h>

void pulsesequence(void)
{
    mod2(ct, v3);
    status(A);
    delay(d1);
    if (ix == 1) {
        rcvrstepsize(-2.5);
        rcvrphase(v3);
        delay(7.0e-6);
        rcvrphase(-1);
        delay(9.0e-6);
        rcvrphase(v3);
    }
    status(B);
    rgpulse(pw, one, rof1, rof2);
    delay(d2);
    status(C);
    if (getval("rxexplicit") == 1.0) {
        startacq(8.0e-6);
        acquire(np / 2.0, 1.0 / sw);
        acquire(np / 2.0, 1.0 / sw);
        endacq();
    }
}
