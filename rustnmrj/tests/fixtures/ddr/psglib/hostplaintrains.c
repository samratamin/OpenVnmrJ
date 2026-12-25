// SPDX-License-Identifier: Apache-2.0

#include <solidstandard.h>

void pulsesequence(void)
{
    MPSEQ proton = getdumbo("dumboH", 0, 31.25, 0.05, 1, 1);
    MPSEQ carbon = getpmlg("pmlgX", 0, proton.phAccum, 0.0, 2, 1);
    status(A);
    delay(d1);
    status(B);
    rcvroff();
    _mpseqon(proton, one);
    delay(proton.t);
    _mpseqoff(proton);
    _mpseqon(carbon, two);
    delay(carbon.t);
    _mpseqoff(carbon);
    rgpulse(pw, zero, 0.0, 0.0);
    rcvron();
    status(C);
}
