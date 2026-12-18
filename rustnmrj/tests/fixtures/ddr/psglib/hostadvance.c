#include <standard.h>
#include "hostadvance.h"

static const double scale[] = {1.0, 0.5};

void pulsesequence(void)
{
    char prep[MAXSTR];
    const excitation train[] = {{scale[0], one}, {scale[1], two}};
    getstr("prep", prep);
    status(A);
    delay(d1);
    if (prep[0] == 'y')
        obspwrf(HALF_FINE);
    status(B);
    for (int i = 0; i < (int)(sizeof(train) / sizeof(train[0])); ++i) {
        rgpulse(scaled_width(train[i], pw), train[i].phase, rof1, rof1);
        delay(d2);
    }
    zgradpulse(-321.625, 0.00034);
    status(C);
    rgpulse(pw, oph, rof1, rof2);
}
