#include "standard.h"

#define HOST(name) __attribute__((import_module("psg"), import_name(name)))

HOST("number") double psg_number(const char *name, int required);
HOST("text") void psg_text(const char *name, char *result);
HOST("table") void psg_table(codeint table, int count, const int *values);
HOST("table_element") void psg_table_element(codeint table, codeint index, codeint destination);
HOST("status") void psg_status(int block);
HOST("delay") void psg_delay(double seconds);
HOST("fine_power") void psg_fine_power(double amplitude);
HOST("gradient") void psg_gradient(double amplitude, double duration);
HOST("pulse") void psg_pulse(const char *shape, double width, codeint phase,
                             double before, double after);
HOST("abort") void psg_abort(const char *message);

double d1, d2, d3, d4, pw, p1, rof1, rof2, alfa, at;
double nt, np, sw, sw1, tpwr, dpwr, sfrq, dfrq;
double satdly, satfrq, satpwr;
char dm[MAXSTR], dmm[MAXSTR], satmode[MAXSTR];

double getval(const char *name) { return psg_number(name, 1); }
void getstr(const char *name, char *result) { psg_text(name, result); }

int getflag(const char *name)
{
    char value[MAXSTR];
    getstr(name, value);
    return value[0] == 'y' || value[0] == 'Y';
}

void settable(codeint table, int count, const int *values) { psg_table(table, count, values); }
void getelem(codeint table, codeint index, codeint destination) { psg_table_element(table, index, destination); }
void setreceiver(codeint table) { getelem(table, ctss, oph); }
void status(int block) { psg_status(block); }
void delay(double seconds) { psg_delay(seconds); }
void hsdelay(double seconds) { delay(seconds); }
void obspwrf(double amplitude) { psg_fine_power(amplitude); }
void zgradpulse(double amplitude, double duration) { psg_gradient(amplitude, duration); }

void pulse(double width, codeint phase)
{
    rgpulse(width, phase, rof1, rof2);
}

void rgpulse(double width, codeint phase, double before, double after)
{
    psg_pulse(0, width, phase, before, after);
}

void shaped_pulse(const char *name, double width, codeint phase,
                  double before, double after)
{
    psg_pulse(name, width, phase, before, after);
}

void abort_message(const char *message, ...)
{
    psg_abort(message);
}

extern void pulsesequence(void);

void rustnmrj_sequence(void)
{
#define READ(name) name = psg_number(#name, 0)
    READ(d1); READ(d2); READ(d3); READ(d4); READ(pw); READ(p1);
    READ(rof1); READ(rof2); READ(alfa); READ(at);
    READ(nt); READ(np); READ(sw); READ(sw1);
    READ(tpwr); READ(dpwr); READ(sfrq); READ(dfrq);
    READ(satdly); READ(satfrq); READ(satpwr);
#undef READ
    getstr("dm", dm);
    getstr("dmm", dmm);
    getstr("satmode", satmode);
    pulsesequence();
}
