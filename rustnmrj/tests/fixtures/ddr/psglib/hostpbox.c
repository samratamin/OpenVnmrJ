#include <standard.h>
#include <Pbox_psg.h>

static int phases[] = {0, 2, 2, 0};
static int shifted[] = {1, 3, 3, 1};

void pulsesequence(void)
{
    shape observe = getRshape("obsfile");
    shape carbon = getRsh("MRCarbon");
    shape proton = getDshape("decfile");
    if (!observe.ok || !carbon.ok || !proton.ok)
        abort_message("Missing saved Pbox calibration");

    settable(t1, 4, phases);
    settable(t2, 4, shifted);
    setreceiver(t1);
    status(A);
    delay(d1);
    status(B);
    pbox_pulse(&observe, t1, rof1, rof1);
    pbox_decpulse(&carbon, t2, rof1, rof1);
    pbox_simpulse(&observe, &carbon, t2, t1, rof1, rof2);
    pbox_decon(&proton);
    delay(40e-6);
    pbox_decoff();
    status(C);
}
