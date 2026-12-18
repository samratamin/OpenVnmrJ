#include <standard.h>

void pulsesequence(void)
{
    initval(3.0, v1);
    initval(2.0, v2);
    status(A);
    delay(d1);
    status(B);
    starthardloop(v1);
        rgpulse(pw, v1, 2e-6, 2e-6);
        delay(25e-6);
    endhardloop();
    loop(v1, v3);
        loop(v2, v4);
            delay(15e-6);
            rgpulse(6e-6, v4, 2e-6, 0);
        endloop(v4);
    endloop(v3);
    status(C);
    rgpulse(pw, oph, rof1, rof2);
}
