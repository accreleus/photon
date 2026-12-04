#!/bin/sh
# GStreamer element availability probe for the Photon Linux client.
#
# Run inside the dev image on a GPU host, e.g. on gpu-test:
#
#   docker run --rm --gpus all \
#     -v deploy_quasar-nvidia-driver:/opt/quasar/nvidia-driver:ro \
#     -v "$PWD:/work" --device /dev/dri photon-linux-dev:latest \
#     sh /work/shells/linux/probe-elements.sh
#
# The NVIDIA decoders register only when the driver volume is mounted and the EGL/GBM environment
# below points into it: without that, `nvcodec` loads, CUDA initialization fails, and `nvh264dec`
# is simply absent — which looks identical to "this machine has no decoder" unless you know to
# check. That is why this script sets the environment itself rather than trusting the caller's.
#
# The recipe is Quasar's own (`quasar/deploy/validate-image.sh`); keep the two in step.
set -eu

QV_NVIDIA_DIR=${QV_NVIDIA_DIR:-/opt/quasar/nvidia-driver}
if [ -d "$QV_NVIDIA_DIR" ]; then
  PATH="$QV_NVIDIA_DIR/bin:$PATH"
  export PATH
  LD_LIBRARY_PATH="$QV_NVIDIA_DIR/lib64${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
  # The runtime-provisioned NVRTC. Guarded: the directory exists only once the agent has
  # provisioned it, and without it the cuda* elements never register.
  if [ -d "$QV_NVIDIA_DIR/cuda/lib64" ]; then
    LD_LIBRARY_PATH="$QV_NVIDIA_DIR/cuda/lib64:$LD_LIBRARY_PATH"
  fi
  export LD_LIBRARY_PATH
  # Both of these must UNION with the system directories, never replace them: an EGL vendor path
  # listing only the volume loses the container's own glvnd.
  __EGL_VENDOR_LIBRARY_DIRS="$QV_NVIDIA_DIR/glvnd/egl_vendor.d:/etc/glvnd/egl_vendor.d:/usr/share/glvnd/egl_vendor.d"
  __EGL_EXTERNAL_PLATFORM_CONFIG_DIRS="$QV_NVIDIA_DIR/egl_external_platform.d:/usr/share/egl/egl_external_platform.d"
  export __EGL_VENDOR_LIBRARY_DIRS __EGL_EXTERNAL_PLATFORM_CONFIG_DIRS
  VK_ADD_DRIVER_FILES="$QV_NVIDIA_DIR/vulkan/icd.d/nvidia_icd.json"
  export VK_ADD_DRIVER_FILES
  # GBM_BACKENDS_PATH REPLACES Mesa's backend directory, so set it only when the volume actually
  # carries a backend.
  if [ -f "$QV_NVIDIA_DIR/gbm/nvidia-drm_gbm.so" ]; then
    GBM_BACKENDS_PATH="$QV_NVIDIA_DIR/gbm"
    export GBM_BACKENDS_PATH
  fi
else
  echo "probe-elements: no NVIDIA driver volume at $QV_NVIDIA_DIR — nvcodec decoders will be absent" >&2
fi

echo "gstreamer: $(gst-inspect-1.0 --version | head -1)"
if command -v nvidia-smi >/dev/null 2>&1; then
  echo "nvidia-smi: $(nvidia-smi --query-gpu=name,driver_version --format=csv,noheader 2>&1 | head -1)"
else
  echo "nvidia-smi: not present"
fi
echo

# Transport, then the decoders the Linux adapter chooses between, then the software decoders it
# refuses, then present, then audio.
for element in \
  webrtcbin nicesrc nicesink rtpulpfecdec \
  nvh264dec nvh264sldec nvh265dec nvh265sldec nvav1dec \
  vah264dec vah265dec vaav1dec \
  avdec_h264 avdec_h265 \
  gtk4paintablesink glupload gldownload waylandsink \
  pulsesink pulsesrc pipewiresink pipewiresrc \
  rtpopusdepay opusdec opusenc rtpopuspay audioconvert audioresample; do
  if gst-inspect-1.0 "$element" >/dev/null 2>&1; then
    version=$(gst-inspect-1.0 "$element" 2>/dev/null | sed -n 's/^  Version *//p' | head -1)
    printf '%-18s FOUND    %s\n' "$element" "$version"
  else
    printf '%-18s MISSING\n' "$element"
  fi
done
