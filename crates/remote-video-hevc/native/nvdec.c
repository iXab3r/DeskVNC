// NVDEC ABI headers from nv-codec-headers n12.1.14.0, commit 1889e62.
// Resolve the installed display driver's decode API at runtime.
#include "nvcodec/dynlink_cuda.h"
#include "nvcodec/dynlink_nvcuvid.h"
#include <stdlib.h>
#include <string.h>
#ifdef _WIN32
#include <windows.h>
typedef HMODULE Library;
#define SYMBOL GetProcAddress
#define CLOSE_LIBRARY FreeLibrary
#else
#include <dlfcn.h>
typedef void *Library;
#define SYMBOL dlsym
#define CLOSE_LIBRARY dlclose
#endif

#define CUDA_FUNCTIONS(X)                                                      \
  X(cuInit)                                                                    \
  X(cuDeviceGetCount)                                                          \
  X(cuDeviceGet) X(cuCtxCreate_v2) X(cuCtxDestroy_v2) X(cuCtxPushCurrent_v2)   \
      X(cuCtxPopCurrent_v2) X(cuMemcpy2D_v2)
#define VIDEO_FUNCTIONS(X)                                                     \
  X(cuvidGetDecoderCaps)                                                       \
  X(cuvidCreateDecoder)                                                        \
  X(cuvidDestroyDecoder) X(cuvidCreateVideoParser) X(cuvidDestroyVideoParser)  \
      X(cuvidParseVideoData) X(cuvidDecodePicture) X(cuvidMapVideoFrame64)     \
          X(cuvidUnmapVideoFrame64)
typedef struct {
  Library cuda, video;
  cudaVideoChromaFormat chroma;
  cudaVideoSurfaceFormat format;
#define DECLARE(name) t##name *name;
  CUDA_FUNCTIONS(DECLARE)
  VIDEO_FUNCTIONS(DECLARE)
#undef DECLARE
  CUcontext context;
  CUvideoparser parser;
  CUvideodecoder decoder;
  unsigned width, height, surfaces;
  int full_range, matrix, painted;
  unsigned char *planes, *output;
} Decoder;

static int CUDAAPI sequence(void *opaque, CUVIDEOFORMAT *f) {
  Decoder *d = opaque;
  if (f->codec != cudaVideoCodec_HEVC || f->chroma_format != d->chroma ||
      f->bit_depth_luma_minus8 || f->bit_depth_chroma_minus8 ||
      !f->progressive_sequence || f->display_area.left || f->display_area.top ||
      f->display_area.right != (int)d->width ||
      f->display_area.bottom != (int)d->height || f->coded_width < d->width ||
      f->coded_height < d->height || f->coded_width > d->width + 63 ||
      f->coded_height > d->height + 63 || !f->min_num_decode_surfaces ||
      f->min_num_decode_surfaces > 20)
    return 0;
  d->full_range = f->video_signal_description.video_full_range_flag;
  d->matrix = f->video_signal_description.matrix_coefficients;
  if (d->decoder)
    return d->surfaces;
  CUVIDDECODECREATEINFO cfg = {0};
  cfg.CodecType = f->codec;
  cfg.ChromaFormat = f->chroma_format;
  cfg.ulWidth = f->coded_width;
  cfg.ulHeight = f->coded_height;
  cfg.display_area.right = (short)d->width;
  cfg.display_area.bottom = (short)d->height;
  cfg.ulTargetWidth = d->width;
  cfg.ulTargetHeight = d->height;
  cfg.OutputFormat = d->format;
  cfg.ulNumOutputSurfaces = 1;
  cfg.ulNumDecodeSurfaces = d->surfaces = f->min_num_decode_surfaces;
  return d->cuvidCreateDecoder(&d->decoder, &cfg) == CUDA_SUCCESS ? d->surfaces
                                                                  : 0;
}

static int CUDAAPI picture(void *opaque, CUVIDPICPARAMS *p) {
  Decoder *d = opaque;
  return d->decoder && d->cuvidDecodePicture(d->decoder, p) == CUDA_SUCCESS;
}
static unsigned char clamp_byte(int v) {
  return (unsigned char)(v < 0 ? 0 : v > 255 ? 255 : v);
}
static int CUDAAPI display(void *opaque, CUVIDPARSERDISPINFO *p) {
  Decoder *d = opaque;
  if (!p || !p->progressive_frame || d->painted)
    return 0;
  if (!d->output) {
    d->painted = 1;
    return 1;
  }
  CUVIDPROCPARAMS params = {0};
  params.progressive_frame = 1;
  unsigned pitch = 0;
  unsigned long long device = 0;
  if (d->cuvidMapVideoFrame64(d->decoder, p->picture_index, &device, &pitch,
                              &params))
    return 0;
  size_t area = (size_t)d->width * d->height;
  CUDA_MEMCPY2D copy = {0};
  copy.srcMemoryType = CU_MEMORYTYPE_DEVICE;
  copy.srcDevice = device;
  copy.srcPitch = pitch;
  copy.dstMemoryType = CU_MEMORYTYPE_HOST;
  copy.dstHost = d->planes;
  copy.dstPitch = copy.WidthInBytes = d->width;
  int nv12 = d->format == cudaVideoSurfaceFormat_NV12;
  copy.Height = nv12 ? d->height + d->height / 2 : d->height * 3;
  CUresult result = d->cuMemcpy2D_v2(&copy);
  if (d->cuvidUnmapVideoFrame64(d->decoder, device) || result)
    return 0;
  // Apple SDR uses full-range BT.709. Also honor studio range and BT.601.
  int bt601 = d->matrix == 5 || d->matrix == 6;
  int rv = bt601 ? 359 : 403, gu = bt601 ? 88 : 48;
  int gv = bt601 ? 183 : 120, bu = bt601 ? 454 : 475;
  if (!d->full_range) {
    rv = rv * 255 / 224;
    gu = gu * 255 / 224;
    gv = gv * 255 / 224;
    bu = bu * 255 / 224;
  }
  for (unsigned row = 0; row < d->height; row++) {
    size_t base = (size_t)row * d->width;
    size_t uv_base = nv12 ? (size_t)(row / 2) * d->width : base;
    for (unsigned col = 0; col < d->width; col++) {
      size_t i = base + col, uv = uv_base + (nv12 ? col & ~1u : col);
      int y = d->planes[i], u = (int)d->planes[area + uv] - 128;
      int v = (int)d->planes[area + uv + (nv12 ? 1 : area)] - 128;
      y = (d->full_range ? 256 * y : 298 * (y - 16)) + 128;
      d->output[4 * i] = clamp_byte((y + rv * v) >> 8);
      d->output[4 * i + 1] = clamp_byte((y - gu * u - gv * v) >> 8);
      d->output[4 * i + 2] = clamp_byte((y + bu * u) >> 8);
      d->output[4 * i + 3] = 255;
    }
  }
  d->painted = 1;
  return 1;
}

void desk_hevc_close(Decoder *d) {
  if (!d)
    return;
  if (d->context) {
    if (!d->cuCtxPushCurrent_v2(d->context)) {
      CUcontext popped;
      if (d->parser)
        d->cuvidDestroyVideoParser(d->parser);
      if (d->decoder)
        d->cuvidDestroyDecoder(d->decoder);
      d->cuCtxPopCurrent_v2(&popped);
    }
    d->cuCtxDestroy_v2(d->context);
  }
  if (d->video)
    CLOSE_LIBRARY(d->video);
  if (d->cuda)
    CLOSE_LIBRARY(d->cuda);
  free(d->planes);
  free(d);
}

static Decoder *open_decoder(unsigned w, unsigned h, int main420) {
  Decoder *d = calloc(1, sizeof(*d));
  if (!d)
    return NULL;
  d->chroma = main420 ? cudaVideoChromaFormat_420 : cudaVideoChromaFormat_444;
  d->format =
      main420 ? cudaVideoSurfaceFormat_NV12 : cudaVideoSurfaceFormat_YUV444;
#ifdef _WIN32
  d->cuda = LoadLibraryExW(L"nvcuda.dll", NULL, LOAD_LIBRARY_SEARCH_SYSTEM32);
  d->video = LoadLibraryExW(L"nvcuvid.dll", NULL, LOAD_LIBRARY_SEARCH_SYSTEM32);
#else
  d->cuda = dlopen("libcuda.so.1", RTLD_NOW | RTLD_LOCAL);
  d->video = dlopen("libnvcuvid.so.1", RTLD_NOW | RTLD_LOCAL);
#endif
  if (!d->cuda || !d->video)
    goto fail;
#define LOAD_CUDA(name)                                                        \
  if (!(d->name = (t##name *)SYMBOL(d->cuda, #name)))                          \
    goto fail;
#define LOAD_VIDEO(name)                                                       \
  if (!(d->name = (t##name *)SYMBOL(d->video, #name)))                         \
    goto fail;
  CUDA_FUNCTIONS(LOAD_CUDA)
  VIDEO_FUNCTIONS(LOAD_VIDEO)
  int count = 0;
  if (d->cuInit(0) || d->cuDeviceGetCount(&count))
    goto fail;
  for (int i = 0; i < count; i++) {
    CUdevice dev;
    if (d->cuDeviceGet(&dev, i) ||
        d->cuCtxCreate_v2(&d->context, CU_CTX_SCHED_BLOCKING_SYNC, dev))
      continue;
    CUVIDDECODECAPS caps = {0};
    caps.eCodecType = cudaVideoCodec_HEVC;
    caps.eChromaFormat = d->chroma;
    CUVIDPARSERPARAMS p = {0};
    p.CodecType = cudaVideoCodec_HEVC;
    p.ulMaxNumDecodeSurfaces = 1;
    p.pUserData = d;
    p.pfnSequenceCallback = sequence;
    p.pfnDecodePicture = picture;
    p.pfnDisplayPicture = display;
    if (!d->cuvidGetDecoderCaps(&caps) && caps.bIsSupported &&
        (caps.nOutputFormatMask & (1u << d->format)) && w >= caps.nMinWidth &&
        w <= caps.nMaxWidth && h >= caps.nMinHeight && h <= caps.nMaxHeight &&
        ((w + 15) / 16) * ((h + 15) / 16) <= caps.nMaxMBCount)
      d->cuvidCreateVideoParser(&d->parser, &p);
    CUcontext popped;
    d->cuCtxPopCurrent_v2(&popped);
    if (d->parser)
      break;
    d->cuCtxDestroy_v2(d->context);
    d->context = NULL;
  }
  if (!d->parser)
    goto fail;
  d->width = w;
  d->height = h;
  size_t area = (size_t)w * h;
  d->planes = malloc(main420 ? area + area / 2 : area * 3);
  if (d->planes)
    return d;
fail:
  desk_hevc_close(d);
  return NULL;
}

static int decode_annex(Decoder *d, const unsigned char *data, size_t length,
                        unsigned char *pixels) {
  int result = -1;
  if (!d->cuCtxPushCurrent_v2(d->context)) {
    CUVIDSOURCEDATAPACKET packet = {0};
    packet.flags = CUVID_PKT_ENDOFPICTURE;
    packet.payload = data;
    packet.payload_size = (unsigned long)length;
    d->painted = 0;
    d->output = pixels;
    result = d->cuvidParseVideoData(d->parser, &packet);
    d->output = NULL;
    if (!result && !d->painted)
      result = -1;
    CUcontext popped;
    d->cuCtxPopCurrent_v2(&popped);
  }
  return result;
}

#ifdef _WIN32
Decoder *desk_hevc_open(unsigned w, unsigned h,
                        const unsigned char *const *sets,
                        const size_t *lengths) {
  (void)sets;
  (void)lengths;
  return open_decoder(w, h, 0);
}

int desk_hevc_decode(Decoder *d, const unsigned char *data, size_t length,
                     unsigned char *pixels) {
  unsigned char *annex = malloc(length);
  if (!annex)
    return -1;
  size_t offset = 0;
  while (length - offset >= 4) {
    const unsigned char *p = data + offset;
    size_t n = ((size_t)p[0] << 24) | ((size_t)p[1] << 16) |
               ((size_t)p[2] << 8) | p[3];
    if (!n || n > length - offset - 4)
      break;
    memcpy(annex + offset, "\0\0\0\1", 4);
    memcpy(annex + offset + 4, p + 4, n);
    offset += 4 + n;
  }
  int result = offset == length ? decode_annex(d, annex, length, pixels) : -1;
  free(annex);
  return result;
}
#else
Decoder *desk_nvdec_main_open(unsigned w, unsigned h) {
  if (!w || !h || ((w | h) & 1) || w > 4096 || h > 2160)
    return NULL;
  return open_decoder(w, h, 1);
}

int desk_nvdec_main_decode(Decoder *d, const unsigned char *data, size_t length,
                           unsigned char *pixels) {
  return decode_annex(d, data, length, pixels);
}
#endif
