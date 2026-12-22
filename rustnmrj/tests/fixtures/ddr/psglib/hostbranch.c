#include <standard.h>

void pulsesequence(void)
{
    status(A);
    delay(d1);
    status(B);
    obspower(44.0);
    ifmod2zero(ct);
        rgpulse(pw, one, rof1, rof2);
        delay(7e-6);
    elsenz(ct);
        rgpulse(2.0 * pw, two, rof1, rof2);
        delay(9e-6);
    endif(ct);
    mod2(ct, v1);
    ifzero(v1);
        delay(8e-6);
    endif(v1);
    rgpulse(pw, oph, rof1, rof2);
    delay(d2);
    status(C);
}
