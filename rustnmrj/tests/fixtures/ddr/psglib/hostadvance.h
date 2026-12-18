#ifndef HOSTADVANCE_H
#define HOSTADVANCE_H
#define HALF_FINE 2048
typedef struct { double width; codeint phase; } excitation;
static double scaled_width(excitation pulse, double base)
{
    return pulse.width * base;
}
#endif
