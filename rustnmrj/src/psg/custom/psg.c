#include "standard.h"

#define HOST(name) __attribute__((import_module("psg"), import_name(name)))

HOST("number") double psg_number(const char *name, int required);
HOST("text") void psg_text(const char *name, char *result);
HOST("table") void psg_table(codeint table, int count, const int *values);
HOST("load_table") int psg_load_table(const char *name);
HOST("table_math") void psg_table_math(int op, codeint table, int value, int modulus, int from_table);
HOST("table_element") void psg_table_element(codeint table, codeint index, codeint destination);
HOST("loop_begin") int psg_loop_begin(codeint count, codeint counter);
HOST("loop_end") void psg_loop_end(codeint counter);
HOST("branch") void psg_branch(int operation, codeint register_index);
HOST("set_phase") void psg_set_phase(int channel, codeint phase, int fine);
HOST("phase_step") void psg_phase_step(int channel, double step);
HOST("rotor_sync") void psg_rotor_sync(codeint count);
HOST("program_start") void psg_program_start(int channel, const char *name,
                                            double width90, double resolution);
HOST("spinlock") void psg_spinlock(int channel, const char *name, double width90,
                                    double resolution, codeint phase, int cycles);
HOST("program_stop") void psg_program_stop(int channel);
HOST("transmit_gate") void psg_transmit_gate(int channel, int on);
HOST("status") void psg_status(int block);
HOST("startacq") void psg_startacq(double delay);
HOST("acquire") void psg_acquire(double points, double dwell);
HOST("endacq") void psg_endacq(void);
HOST("delay") void psg_delay(double seconds);
HOST("fine_power") void psg_fine_power(int channel, double amplitude);
HOST("coarse_power") void psg_coarse_power(int channel, double power);
HOST("carrier_offset") void psg_carrier_offset(int channel, double offset);
HOST("amplifier_blank") void psg_amplifier_blank(int channel, int blank);
HOST("pulse_pair") void psg_pulse_pair(const char *obs_shape, const char *dec_shape,
                                      double observe, double decouple,
                                      codeint first, codeint second, double before, double after);
HOST("rt") void psg_rt(int op, codeint left, codeint right, codeint destination);
HOST("rt_init") void psg_rt_init(double value, codeint variable);
HOST("gradient_level") void psg_gradient_level(int axis, double amplitude);
HOST("gradient") void psg_gradient(double amplitude, double duration);
HOST("pulse") void psg_pulse(int channel, const char *shape, double width, codeint phase,
                             double before, double after);
HOST("abort") void psg_abort(const char *message);

double d1, d2, d3, d4, pw, p1, rof1, rof2, alfa, at;
double nt, np, sw, sw1, tpwr, dpwr, sfrq, dfrq, tof, dof;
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
int loadtable(const char *name) { return psg_load_table(name); }
void tsadd(codeint table, int value, int modulus) { psg_table_math(30, table, value, modulus, 0); }
void tssub(codeint table, int value, int modulus) { psg_table_math(31, table, value, modulus, 0); }
void tsmult(codeint table, int value, int modulus) { psg_table_math(32, table, value, modulus, 0); }
void tsdiv(codeint table, int value, int modulus) { psg_table_math(33, table, value, modulus, 0); }
void ttadd(codeint table, codeint value, int modulus) { psg_table_math(30, table, value, modulus, 1); }
void ttsub(codeint table, codeint value, int modulus) { psg_table_math(31, table, value, modulus, 1); }
void ttmult(codeint table, codeint value, int modulus) { psg_table_math(32, table, value, modulus, 1); }
void ttdiv(codeint table, codeint value, int modulus) { psg_table_math(33, table, value, modulus, 1); }
void getelem(codeint table, codeint index, codeint destination) { psg_table_element(table, index, destination); }
void setreceiver(codeint table) { getelem(table, ctss, oph); }
void assign(codeint source, codeint destination) { psg_rt(20, source, 0, destination); }
void add(codeint left, codeint right, codeint destination) { psg_rt(30, left, right, destination); }
void sub(codeint left, codeint right, codeint destination) { psg_rt(31, left, right, destination); }
void mod2(codeint source, codeint destination) { psg_rt(21, source, 0, destination); }
void mod4(codeint source, codeint destination) { psg_rt(22, source, 0, destination); }
void mult(codeint left, codeint right, codeint destination) { psg_rt(32, left, right, destination); }
void divn(codeint left, codeint right, codeint destination) { psg_rt(33, left, right, destination); }
void modn(codeint left, codeint right, codeint destination) { psg_rt(34, left, right, destination); }
void dbl(codeint source, codeint destination) { psg_rt(24, source, 0, destination); }
void hlv(codeint source, codeint destination) { psg_rt(23, source, 0, destination); }
void incr(codeint variable) { psg_rt(2, variable, 0, variable); }
void decr(codeint variable) { psg_rt(3, variable, 0, variable); }
void initval(double value, codeint variable) { psg_rt_init(value, variable); }
int loop(codeint count, codeint counter) { return psg_loop_begin(count, counter); }
void endloop(codeint counter) { psg_loop_end(counter); }
int rlloop(int repetitions, codeint count, codeint counter)
{
    initval(repetitions, count);
    return psg_loop_begin(count, counter);
}
void rlendloop(codeint counter) { psg_loop_end(counter); }
void starthardloop(codeint count) { psg_loop_begin(count, 94); }
void endhardloop(void) { psg_loop_end(94); }
void ifzero(codeint register_index) { psg_branch(0, register_index); }
void ifmod2zero(codeint register_index) { psg_branch(1, register_index); }
void elsenz(codeint register_index) { psg_branch(2, register_index); }
void endif(codeint register_index) { psg_branch(3, register_index); }
void txphase(codeint phase) { psg_set_phase(0, phase, 0); }
void decphase(codeint phase) { psg_set_phase(1, phase, 0); }
void obsstepsize(double step) { psg_phase_step(0, step); }
void decstepsize(double step) { psg_phase_step(1, step); }
void xmtrphase(codeint phase) { psg_set_phase(0, phase, 1); }
void dcplrphase(codeint phase) { psg_set_phase(1, phase, 1); }
void rotorsync(codeint count) { psg_rotor_sync(count); }
void obsprgon(const char *name, double width90, double resolution)
{
    psg_program_start(0, name, width90, resolution);
}
void spinlock(const char *name, double width90, double resolution, codeint phase, int cycles)
{
    psg_spinlock(0, name, width90, resolution, phase, cycles);
}
void decspinlock(const char *name, double width90, double resolution, codeint phase, int cycles)
{
    psg_spinlock(1, name, width90, resolution, phase, cycles);
}
void obsprgoff(void) { psg_program_stop(0); }
void decprgon(const char *name, double width90, double resolution)
{
    psg_program_start(1, name, width90, resolution);
}
void decprgoff(void) { psg_program_stop(1); }
void xmtron(void) { psg_transmit_gate(0, 1); }
void xmtroff(void) { psg_transmit_gate(0, 0); }
void decon(void) { psg_transmit_gate(1, 1); }
void decoff(void) { psg_transmit_gate(1, 0); }
void status(int block) { psg_status(block); }
void startacq(double delay) { psg_startacq(delay); }
void acquire(double points, double dwell) { psg_acquire(points, dwell); }
void endacq(void) { psg_endacq(); }
void delay(double seconds) { psg_delay(seconds); }
void hsdelay(double seconds) { delay(seconds); }
void obspwrf(double amplitude) { psg_fine_power(0, amplitude); }
void decpwrf(double amplitude) { psg_fine_power(1, amplitude); }
void obspower(double power) { psg_coarse_power(0, power); }
void decpower(double power) { psg_coarse_power(1, power); }
void obsoffset(double offset) { psg_carrier_offset(0, offset); }
void decoffset(double offset) { psg_carrier_offset(1, offset); }
void obsblank(void) { psg_amplifier_blank(0, 1); }
void obsunblank(void) { psg_amplifier_blank(0, 0); }
void decblank(void) { psg_amplifier_blank(1, 1); }
void decunblank(void) { psg_amplifier_blank(1, 0); }
void zgradpulse(double amplitude, double duration) { psg_gradient(amplitude, duration); }
void rgradient(char axis, double amplitude) { psg_gradient_level(axis, amplitude); }

void pulse(double width, codeint phase)
{
    rgpulse(width, phase, rof1, rof2);
}

void rgpulse(double width, codeint phase, double before, double after)
{
    psg_pulse(0, 0, width, phase, before, after);
}

void decrgpulse(double width, codeint phase, double before, double after)
{
    psg_pulse(1, 0, width, phase, before, after);
}

void simpulse(double observe_width, double decoupler_width, codeint observe_phase,
              codeint decoupler_phase, double before, double after)
{
    psg_pulse_pair(0, 0, observe_width, decoupler_width, observe_phase,
                   decoupler_phase, before, after);
}

void simshaped_pulse(const char *observe, const char *decoupler,
                     double observe_width, double decoupler_width,
                     codeint observe_phase, codeint decoupler_phase,
                     double before, double after)
{
    psg_pulse_pair(observe, decoupler, observe_width, decoupler_width,
                   observe_phase, decoupler_phase, before, after);
}

void shaped_pulse(const char *name, double width, codeint phase,
                  double before, double after)
{
    psg_pulse(0, name, width, phase, before, after);
}

void decshaped_pulse(const char *name, double width, codeint phase,
                     double before, double after)
{
    psg_pulse(1, name, width, phase, before, after);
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
    READ(tpwr); READ(dpwr); READ(sfrq); READ(dfrq); READ(tof); READ(dof);
    READ(satdly); READ(satfrq); READ(satpwr);
#undef READ
    getstr("dm", dm);
    getstr("dmm", dmm);
    getstr("satmode", satmode);
    pulsesequence();
}
