/* Opt-in Linux benchmark probe. Keep allocator work on a dedicated thread. */
#include <malloc.h>
#include <pthread.h>
#include <signal.h>
#include <stddef.h>

static sigset_t trim_signal;

static void *trim_on_request(void *context)
{
    (void) context;
    int signal_number;
    while (sigwait(&trim_signal, &signal_number) == 0)
        malloc_trim(0);
    return NULL;
}

__attribute__((constructor))
static void install_probe(void)
{
    pthread_t thread;
    sigemptyset(&trim_signal);
    sigaddset(&trim_signal, SIGUSR2);
    /* Threads started by the app inherit this signal mask. */
    if (pthread_sigmask(SIG_BLOCK, &trim_signal, NULL) == 0
        && pthread_create(&thread, NULL, trim_on_request, NULL) == 0)
        pthread_detach(thread);
}
