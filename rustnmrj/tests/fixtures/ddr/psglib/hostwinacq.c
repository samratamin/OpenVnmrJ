#include <standard.h>

void pulsesequence(void)
{
    mod2(ct, v1);
    status(A);
    delay(d1);
    status(B);
    loop(v1, v2);
        rgpulse(4e-6, v2, 2e-6, 2e-6);
        delay(17e-6);
    endloop(v2);
    rgpulse(pw, oph, rof1, rof2);
    delay(d2);
    status(C);
    startacq(8e-6);
    acquire(np / 2.0, 1.0/sw);
    acquire(np / 2.0, 1.0/sw);
    endacq();
    delay(11e-6);
}
