#include <standard.h>

void pulsesequence(void)
{
    status(A);
    delay(d1);
    status(B);
    obspower(40.0);
    decpower(24.0);
    obsoffset(1385.0);
    decoffset(-247.5);
    obsblank();
    decblank();
    delay(23e-6);
    obsunblank();
    decunblank();
    rgpulse(pw, one, rof1, rof2);
    decrgpulse(2.0 * pw, two, rof1, rof2);
    obsoffset(tof);
    decoffset(dof);
    status(C);
}
