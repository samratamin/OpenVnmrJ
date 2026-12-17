#include <standard.h>

void pulsesequence(void)
{
    status(A);
    delay(d1);
    obspwrf(2200);
    status(C);
    shaped_pulse("MRExcite", pw, oph, rof1, rof2);
    obspwrf(4095);
}
