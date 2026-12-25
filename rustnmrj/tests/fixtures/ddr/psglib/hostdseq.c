// SPDX-License-Identifier: Apache-2.0
#include <standard.h>
#include <solidstandard.h>

void pulsesequence(void)
{
    DSEQ dec = getdseq("H");
    delay(d1);
    rgpulse(pw, zero, rof1, rof2);
    _dseqon(dec);
    delay(0.000004);
    startacq(0.000005);
    acquire(np, 1.0 / sw);
    endacq();
    _dseqoff(dec);
}
