#include <standard.h>

void pulsesequence(void)
{
    double refocus = 2 * getval("pw");
    status(A);
    delay(d1);
    status(B);
    rgpulse(pw, one, rof1, rof1);
    delay(d2);
    obspwrf(1777);
    rgpulse(refocus, two, rof1, rof2);
    delay(d2 / 2);
    obspwrf(4095);
    status(C);
    rgpulse(p1, oph, rof2, rof1);
}
