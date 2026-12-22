#include <standard.h>

void pulsesequence(void)
{
    initval(1.0, v1);
    status(A);
    delay(d1);
    status(B);
    obspower(42.0);
    decpower(30.0);
    obspwrf(2048.0);
    decpwrf(2700.0);
    simshaped_pulse("MRExcite", "", 600e-6, 240e-6, v1, two, rof1, rof2);
    delay(7e-6);
    simshaped_pulse("MRExcite", "MRExcite", 300e-6, 840e-6, one, three, rof1, rof2);
    status(C);
}
