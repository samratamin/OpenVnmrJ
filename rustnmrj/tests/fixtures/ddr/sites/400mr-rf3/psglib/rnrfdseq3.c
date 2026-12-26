/* SPDX-License-Identifier: Apache-2.0 */
#include <standard.h>
#include <solidstandard.h>

static int phases[] = {0, 2, 1, 3};

void pulsesequence(void)
{
    DSEQ dec2 = getdseq("Y");
    strcpy(dec2.t.ch, "dec2");
    strcpy(dec2.s.ch, "dec2");
    dec2.s.preset2 = (int)getvalnwarn("rnstop");
    settable(t1, 4, phases);
    setreceiver(t1);
    status(A);
    delay(d1);
    status(B);
    obspower(35);
    obspwrf(1600);
    decpower(33);
    decpwrf(1200);
    dec2power(40);
    dec2pwrf(1300);
    rgpulse(3.0e-6, zero, 0.0, 0.0);
    _dseqon(dec2);
    obsblank();
    delay(getval("rnrd") * 1.0e-6);
    startacq(getval("rnad") * 1.0e-6);
    acquire(np, 1.0 / sw);
    endacq();
    _dseqoff(dec2);
    obsunblank();
}
