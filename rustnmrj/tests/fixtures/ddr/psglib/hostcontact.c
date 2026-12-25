// SPDX-License-Identifier: Apache-2.0

#include <solidstandard.h>

void pulsesequence(void)
{
    CP contact = getcp("HX", 0.0, 0.0, 0, 1);
    DSEQ acquisition = getdseq("H");

    obsunblank();
    decunblank();
    delay(d1);
    decpwrf(getval("aH90"));
    decrgpulse(getval("pwH90"), zero, 0.0, 0.0);
    _cp_(contact, three, one);

    _dseqon(acquisition);
    obsblank();
    delay(4.0e-6);
    startacq(5.0e-6);
    acquire(np, 1.0 / sw);
    endacq();
    _dseqoff(acquisition);
    obsunblank();
    decunblank();
}
