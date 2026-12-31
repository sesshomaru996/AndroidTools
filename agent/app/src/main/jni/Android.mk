AGENT_PATH := $(call my-dir)
ENGINE_PATH := $(AGENT_PATH)/vendor/hev-socks5-tunnel
include $(ENGINE_PATH)/third-part/yaml/Android.mk
include $(ENGINE_PATH)/third-part/lwip/Android.mk
include $(ENGINE_PATH)/third-part/hev-task-system/Android.mk

LOCAL_PATH := $(AGENT_PATH)
SRCDIR := $(ENGINE_PATH)/src
include $(CLEAR_VARS)
include $(ENGINE_PATH)/build.mk
LOCAL_MODULE := androidtools-vpn
LOCAL_SRC_FILES := agent-tunnel.c \
    $(patsubst $(LOCAL_PATH)/%,%,$(filter-out %/hev-main.c %/hev-jni.c %/hev-socks5-tunnel.c,$(SRCFILES)))
LOCAL_C_INCLUDES := $(SRCDIR) $(SRCDIR)/misc $(SRCDIR)/core/include \
    $(ENGINE_PATH)/third-part/yaml/include \
    $(ENGINE_PATH)/third-part/lwip/src/include \
    $(ENGINE_PATH)/third-part/lwip/src/ports/include \
    $(ENGINE_PATH)/third-part/hev-task-system/include
LOCAL_CFLAGS += -DFD_SET_DEFINED -DSOCKLEN_T_DEFINED
ifeq ($(TARGET_ARCH_ABI),armeabi-v7a)
LOCAL_CFLAGS += -mfpu=neon
endif
LOCAL_STATIC_LIBRARIES := yaml lwip hev-task-system
include $(BUILD_SHARED_LIBRARY)
