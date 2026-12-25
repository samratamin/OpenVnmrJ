// SPDX-License-Identifier: Apache-2.0

#include <solidstandard.h>

void pulsesequence(void)
{
    static int phases[] = {1, 3, 2, 0};
    WMPA refocus = getidref("idrefX");
    DSEQ decoupling = getdseq("H");
    settable(t1, 4, phases);
    setreceiver(t1);
    status(A);
    delay(d1);
    status(B);
    rcvroff();
    rgpulse(pw, zero, 2e-6, 2e-6);
    _dseqon(decoupling);
    _idref(refocus, decoupling, t1);
    obsblank();
    delay(getval("rd"));
    startacq(getval("ad"));
    acquire(np, 1 / sw);
    endacq();
    _dseqoff(decoupling);
    obsunblank();
    decunblank();
}
