/* SPDX-License-Identifier: MIT
 * Independent test-only FMI 2 Co-Simulation master for the locally built
 * Fmi2CsProbe fixture. Uses the installed, standard FMI2 function typedefs;
 * not an Omola runtime or a general-purpose FMU importer.
 * FMI 2.0.4: https://github.com/modelica/fmi-standard/tree/v2.0.4/headers
 */
#include <fmi2FunctionTypes.h>
#include <dlfcn.h>
#include <errno.h>
#include <limits.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static void logger(fmi2ComponentEnvironment environment, fmi2String instance,
                   fmi2Status status, fmi2String category, fmi2String message, ...) {
    (void)environment;
    /* Do not treat a format string from the FMU as a printf format. */
    fprintf(stderr,"FMI status=%d [%s/%s]: %s\n", (int)status,
            instance ? instance : "", category ? category : "", message ? message : "");
}

static void require_ok(fmi2Status status, const char *operation) {
    if (status != fmi2OK) {
        fprintf(stderr,"%s returned FMI status %d, expected fmi2OK\n",operation,(int)status);
        /* No further calls into an instance after a failing state-machine
         * transition; the short-lived, isolated process exits. */
        exit(EXIT_FAILURE);
    }
}

static void *required_symbol(void *library, const char *name) {
    dlerror();
    void *symbol = dlsym(library,name);
    const char *error=dlerror();
    if (error || !symbol) {
        fprintf(stderr,"required FMI symbol %s unavailable: %s\n",name,error ? error : "null symbol");
        exit(EXIT_FAILURE);
    }
    return symbol;
}

#define FMI_FUNCTION(name) name##TYPE *name = (name##TYPE *)required_symbol(library,#name)

int main(int argc, char **argv) {
    if (argc != 5) {
        fprintf(stderr,"expected own generated library, GUID, resources URI, x value reference\n");
        return EXIT_FAILURE;
    }
    errno=0;
    char *end=NULL;
    unsigned long parsed=strtoul(argv[4],&end,10);
    if (errno || *argv[4]=='-' || !*argv[4] || *end || parsed>UINT_MAX) {
        fprintf(stderr,"invalid x value reference\n");
        return EXIT_FAILURE;
    }
    fmi2ValueReference vr=(fmi2ValueReference)parsed;
    void *library=dlopen(argv[1],RTLD_NOW|RTLD_LOCAL);
    if (!library) {
        fprintf(stderr,"could not load own generated FMU: %s\n",dlerror());
        return EXIT_FAILURE;
    }
    FMI_FUNCTION(fmi2GetVersion);
    FMI_FUNCTION(fmi2GetTypesPlatform);
    FMI_FUNCTION(fmi2Instantiate);
    FMI_FUNCTION(fmi2SetupExperiment);
    FMI_FUNCTION(fmi2EnterInitializationMode);
    FMI_FUNCTION(fmi2ExitInitializationMode);
    FMI_FUNCTION(fmi2GetReal);
    FMI_FUNCTION(fmi2DoStep);
    FMI_FUNCTION(fmi2Terminate);
    FMI_FUNCTION(fmi2FreeInstance);
    const char *version=fmi2GetVersion();
    const char *platform=fmi2GetTypesPlatform();
    if (!version || strcmp(version,"2.0") || !platform || strcmp(platform,"default")) {
        fprintf(stderr,"unexpected FMI API version or types platform\n");
        return EXIT_FAILURE;
    }
    const fmi2CallbackFunctions callbacks={logger,calloc,free,NULL,NULL};
    fmi2Component instance=fmi2Instantiate("Fmi2CsProbeExternal",fmi2CoSimulation,
                                          argv[2],argv[3],&callbacks,fmi2False,fmi2False);
    if (!instance) {
        fprintf(stderr,"fmi2Instantiate failed\n");
        return EXIT_FAILURE;
    }
    require_ok(fmi2SetupExperiment(instance,fmi2False,0.0,0.0,fmi2True,1.0),"setup experiment");
    require_ok(fmi2EnterInitializationMode(instance),"enter initialization");
    require_ok(fmi2ExitInitializationMode(instance),"exit initialization");
    puts("time,x");
    for (int step=0;step<=4;step++) {
        fmi2Real time=step*0.25;
        fmi2Real actual=NAN;
        require_ok(fmi2GetReal(instance,&vr,1,&actual),"get x");
        const double expected=2.0+3.0*time;
        if (!isfinite(actual) || fabs(actual-expected)>1e-9) {
            fprintf(stderr,"x(%.17g)=%.17g, expected %.17g\n",time,actual,expected);
            return EXIT_FAILURE;
        }
        printf("%.17g,%.17g\n",time,actual);
        if (step<4) {
            require_ok(fmi2DoStep(instance,time,0.25,fmi2True),"do step");
        }
    }
    require_ok(fmi2Terminate(instance),"terminate");
    fmi2FreeInstance(instance);
    if (dlclose(library)!=0) {
        fprintf(stderr,"dlclose failed: %s\n",dlerror());
        return EXIT_FAILURE;
    }
    return EXIT_SUCCESS;
}
