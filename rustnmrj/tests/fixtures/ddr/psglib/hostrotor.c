#include <standard.h>

void pulsesequence(void)
{
    mod2(ct, v1);
    incr(v1);
    status(A);
    delay(d1);
    status(B);
    rgpulse(pw, zero, rof1, rof2);
    rotorsync(v1);
    rgpulse(pw, oph, rof1, rof2);
    status(C);
}
