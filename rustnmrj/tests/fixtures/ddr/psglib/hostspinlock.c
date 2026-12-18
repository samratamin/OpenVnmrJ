#include <standard.h>

void pulsesequence(void)
{
    initval(2, v1);
    status(A);
    delay(d1);
    status(B);
    obspower(28);
    obspwrf(1750);
    spinlock("MRMod", 18e-6, 45.0, v1, 3);
    decpower(21);
    decpwrf(880);
    decspinlock("waltz16", 24e-6, 90.0, one, 2);
    obspower(tpwr);
    delay(93e-6);
    status(C);
    rgpulse(pw, oph, rof1, rof2);
}
