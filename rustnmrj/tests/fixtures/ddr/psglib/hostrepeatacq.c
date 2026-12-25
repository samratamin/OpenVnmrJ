// SPDX-License-Identifier: Apache-2.0

#include <standard.h>
#include <solidstandard.h>

void pulsesequence(void)
{
    DSEQ dec = getdseq("H");
    double count = getval("echoCount");
    double window = np / (count + 1);
    initval(count, v1);
    status(A);
    delay(d1);
    status(B);
    rgpulse(pw, oph, rof1, rof2);
    _dseqon(dec);
    startacq(5e-6);
    acquire(window, 1.0 / sw);
    loop(v1, v2);
        delay(11.5e-6);
        rcvroff();
        obspwrf(1840);
        rgpulse(10.25e-6, two, 2.0e-6, 3.0e-6);
        rcvron();
        delay(7e-6);
        acquire(window, 1.0 / sw);
    endloop(v2);
    endacq();
    _dseqoff(dec);
}
