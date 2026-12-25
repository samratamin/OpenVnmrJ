// SPDX-License-Identifier: Apache-2.0

#include <solidstandard.h>

void pulsesequence(void)
{
    SHAPE observe = getdfspulse("dfsX", 0.0, 0.0, 0, 1);
    SHAPE proton = getsfspulse("sfsX", 0.0, 0.0, 0, 1);
    strcpy(observe.pars.ch, "obs");
    strcpy(proton.pars.ch, "dec");

    status(A);
    delay(d1);
    status(B);
    rcvroff();
    _shape(observe, one);
    _shape(proton, three);
    rgpulse(pw, two, 2e-6, 2e-6);
    rcvron();
    status(C);
}
