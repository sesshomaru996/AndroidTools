#include <stdint.h>
#include <jni.h>
#include <pthread.h>
#include <lwip/init.h>
#include <hev-task-system.h>
#include "hev-config.h"
#include "hev-logger.h"
#include "hev-socks5-logger.h"
#include "hev-socks5-tunnel.c"

static pthread_mutex_t lifecycle = PTHREAD_MUTEX_INITIALIZER;
static int ready;
static int cancelled;

JNIEXPORT void JNICALL
Java_com_androidtools_agent_AgentVpnService_resetEngine(JNIEnv *env, jclass cls)
{
    pthread_mutex_lock(&lifecycle);
    cancelled = 0;
    pthread_mutex_unlock(&lifecycle);
}

JNIEXPORT void JNICALL
Java_com_androidtools_agent_AgentVpnService_stopEngine(JNIEnv *env, jclass cls)
{
    pthread_mutex_lock(&lifecycle);
    if (!cancelled && ready)
        hev_socks5_tunnel_stop();
    cancelled = 1;
    pthread_mutex_unlock(&lifecycle);
}

JNIEXPORT jint JNICALL
Java_com_androidtools_agent_AgentVpnService_runEngine(JNIEnv *env, jclass cls,
                                                      jbyteArray config, jint fd)
{
    int result = -1;
    pthread_mutex_lock(&lifecycle);
    if (cancelled)
        goto done;
    jbyte *bytes = (*env)->GetByteArrayElements(env, config, NULL);
    if (!bytes)
        goto done;
    result = hev_config_init_from_str((const unsigned char *)bytes,
                                      (*env)->GetArrayLength(env, config));
    (*env)->ReleaseByteArrayElements(env, config, bytes, JNI_ABORT);
    if (result < 0)
        goto done;

    if ((result = hev_logger_init(1, "stderr")) < 0)
        goto config;
    if ((result = hev_socks5_logger_init(1, "stderr")) < 0)
        goto logger;
    if ((result = hev_task_system_init()) < 0)
        goto socks_logger;

    lwip_init();
    result = hev_socks5_tunnel_init(fd);
    if (result >= 0) {
        ready = 1;
        pthread_mutex_unlock(&lifecycle);
        result = hev_socks5_tunnel_run();
        pthread_mutex_lock(&lifecycle);
        ready = 0;
        hev_socks5_tunnel_fini();
    }
    hev_task_system_fini();
socks_logger:
    hev_socks5_logger_fini();
logger:
    hev_logger_fini();
config:
    hev_config_fini();
done:
    pthread_mutex_unlock(&lifecycle);
    return result;
}

JNIEXPORT jlongArray JNICALL
Java_com_androidtools_agent_AgentVpnService_engineStats(JNIEnv *env, jclass cls)
{
    jlong stats[] = {stat_tx_packets, stat_tx_bytes, stat_rx_packets, stat_rx_bytes};
    jlongArray output = (*env)->NewLongArray(env, 4);
    if (output)
        (*env)->SetLongArrayRegion(env, output, 0, 4, stats);
    return output;
}
