#include "standard.h"
#ifndef isactive
#define isactive(name) var_active((name), CURRENT)
#endif

void pulsesequence(void)
{
    double waits[2];
    double widths[2];
    char label[MAXSTR];
    getstrnwarn("missingLabel", label);
    if (label[0] || getvalnwarn("missingNum") != 0.0)
        abort_message("Missing parameters should return their VNMR defaults");
    if (var_active("missingNum", CURRENT) != -1 || isactive("optionalFlag") != 0
        || isactive("pulseWidths") != 1)
        abort_message("Incorrect VNMR parameter activation");
    if (getarray("f1Waits", waits) != 2 || getarray("pulseWidths", widths) != 2)
        abort_message("Incorrect VNMR array length");
    status(A);
    delay(d1);
    status(B);
    obspwrf(widths[0] > 0.01 ? 1730.0 : 1630.0);
    delay(waits[0]);
    rgpulse(widths[1] > 0.01 ? widths[1] * 1e-6 : widths[1], one, rof1, rof2);
    delay(waits[1]);
    status(C);
}
