#include <standard.h>

void pulsesequence(void)
{
    status(A);
    delay(d1);
    status(B);
    decpwrf(850);
    rlloop((int)getval("phase") + 1, v1, v2);
        decprgon("waltz16", 24e-6, 90.0);
        rgpulse(pw, v2, 2e-6, 2e-6);
        delay(55e-6);
        decprgoff();
    rlendloop(v2);
    delay(d2);
    decpwrf(500);
    status(C);
    rgpulse(pw, oph, rof1, rof2);
}
