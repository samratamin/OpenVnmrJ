#include <standard.h>

void pulsesequence(void)
{
    double p = getval("pw");
    int n = (int)(getval("nt") / 4.0);
    status(A);
    delay(d1);
    if (p > 6e-6 && n > 0) {
        obspwrf(2048);
    } else {
        obspwrf(1024);
    }
    status(B);
    for (int i = 0; i < n; i++) {
        rgpulse(p, one, rof1, rof1);
        delay(d2);
    }
    status(C);
    rgpulse(p, oph, rof1, rof2);
}
