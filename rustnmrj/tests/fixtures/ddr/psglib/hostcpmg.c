// SPDX-License-Identifier: Apache-2.0

#include <solidstandard.h>

void pulsesequence(void)
{
    static int echo_phases[] = {0, 2, 1, 3};
    setvvarnumber(30);
    WMPA train = getcpmg("cpmgX");
    DSEQ dseq = getdseq("H");
    settable(t1, 4, echo_phases);
    setreceiver(t1);
    status(A);
    delay(d1);
    status(B);
    rcvroff();
    rgpulse(pw, t1, 2e-6, 2e-6);
    _dseqon(dseq);
    obsblank();
    delay(train.r1);
    startacq(getval("ad"));
    _cpmg(train, t1);
    endacq();
    _dseqoff(dseq);
    obsunblank();
    decunblank();
}
