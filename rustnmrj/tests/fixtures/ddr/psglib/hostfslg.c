// SPDX-License-Identifier: Apache-2.0

#include <solidstandard.h>

void pulsesequence(void)
{
    MPSEQ proton = getfslg("fslgH", 0, 0.0, 0.0, 0, 1);
    MPSEQ observe = getfslg("fslgX", 0, 0.0, 0.0, 0, 1);
    strcpy(proton.ch, "dec");
    strcpy(observe.ch, "obs");

    status(A);
    delay(d1);
    status(B);
    obspower(41.0);
    decpower(27.0);
    rcvroff();
    _mpseqon(proton, one);
    _mpseqon(observe, three);
    delay(proton.t);
    delay(18e-6);
    _mpseqoff(proton);
    _mpseqoff(observe);
    rgpulse(pw, two, 2e-6, 2e-6);
    rcvron();
    status(C);
}
