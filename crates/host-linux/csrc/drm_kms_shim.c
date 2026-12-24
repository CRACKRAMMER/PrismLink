#define _POSIX_C_SOURCE 200809L

/* Thin ISO C99 DRM/KMS framebuffer capture shim for Linux SDDM / pre-login greeter mode.
 * Zero C threads; Rust owns pacing and RAII Drop. Exports zero-copy DMA-BUF fds via
 * drmModeGetFB2 + drmPrimeHandleToFD (with safe drmModeGetFB + MAP_DUMB fallback for VMs
 * like bochs/qxl/simpledrm) and closes every GEM handle immediately to avoid handle leaks. */

#include <drm_fourcc.h>
#include <errno.h>
#include <fcntl.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>
#include <xf86drm.h>
#include <xf86drmMode.h>

typedef struct PlDmaBufDesc {
    uint32_t width;
    uint32_t height;
    uint32_t drm_fourcc;
    uint32_t num_planes;
    uint64_t modifier;
    int32_t fds[4];
    uint32_t offsets[4];
    uint32_t strides[4];
    uint32_t sizes[4];
    uint32_t data_type; /* 0 = DmaBuf, 1 = MemFd, 2 = MemPtr */
    uint32_t _pad;
    const uint8_t *cpu_ptr;
    const uint8_t *cpu_ptrs[4];
} PlDmaBufDesc;

typedef struct PlDrmCrtcInfo {
    uint32_t display_id;
    uint32_t crtc_id;
    uint32_t width;
    uint32_t height;
    uint32_t refresh_mhz;
    char name[64];
} PlDrmCrtcInfo;

typedef struct PlDrmKmsCapture {
    int card_fd;
    char card_path[64];
} PlDrmKmsCapture;

static void pl_kms_set_err(char *err_buf, size_t err_cap, const char *fmt, ...) {
    if (!err_buf || err_cap == 0) {
        return;
    }
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(err_buf, err_cap, fmt, ap);
    va_end(ap);
}

static void pl_kms_close_gem_handles(int fd, const uint32_t handles[4], uint32_t count) {
    for (uint32_t i = 0; i < count && i < 4; i++) {
        uint32_t h = handles[i];
        if (h == 0) {
            continue;
        }
        int seen = 0;
        for (uint32_t j = 0; j < i; j++) {
            if (handles[j] == h) {
                seen = 1;
                break;
            }
        }
        if (seen) {
            continue;
        }
        struct drm_gem_close close_req;
        memset(&close_req, 0, sizeof(close_req));
        close_req.handle = h;
        (void)drmIoctl(fd, DRM_IOCTL_GEM_CLOSE, &close_req);
    }
}

static uint32_t pl_kms_find_primary_plane_fb(int fd, uint32_t crtc_id) {
    drmModePlaneResPtr planes = drmModeGetPlaneResources(fd);
    if (!planes) {
        return 0;
    }
    uint32_t primary_fb = 0;
    uint32_t fallback_fb = 0;

    for (uint32_t i = 0; i < planes->count_planes; i++) {
        drmModePlanePtr p = drmModeGetPlane(fd, planes->planes[i]);
        if (!p) {
            continue;
        }
        if (p->crtc_id == crtc_id && p->fb_id != 0) {
            if (fallback_fb == 0) {
                fallback_fb = p->fb_id;
            }
            drmModeObjectPropertiesPtr props =
                drmModeObjectGetProperties(fd, p->plane_id, DRM_MODE_OBJECT_PLANE);
            if (props) {
                for (uint32_t k = 0; k < props->count_props; k++) {
                    drmModePropertyPtr prop = drmModeGetProperty(fd, props->props[k]);
                    if (prop) {
                        if (strcmp(prop->name, "type") == 0 && props->prop_values[k] == 1) {
                            primary_fb = p->fb_id;
                        }
                        drmModeFreeProperty(prop);
                    }
                    if (primary_fb != 0) {
                        break;
                    }
                }
                drmModeFreeObjectProperties(props);
            }
        }
        drmModeFreePlane(p);
        if (primary_fb != 0) {
            break;
        }
    }

    drmModeFreePlaneResources(planes);
    return primary_fb != 0 ? primary_fb : fallback_fb;
}

static int pl_kms_enumerate_active_crtcs(
    int fd,
    PlDrmCrtcInfo *out_list,
    uint32_t max_count,
    uint32_t *out_fb_ids
) {
    drmModeResPtr res = drmModeGetResources(fd);
    if (!res) {
        return -1;
    }
    int found = 0;
    for (int i = 0; i < res->count_crtcs; i++) {
        drmModeCrtcPtr crtc = drmModeGetCrtc(fd, res->crtcs[i]);
        if (!crtc) {
            continue;
        }
        uint32_t fb_id = pl_kms_find_primary_plane_fb(fd, crtc->crtc_id);
        if (fb_id == 0) {
            fb_id = crtc->buffer_id;
        }
        if (crtc->mode_valid && crtc->width > 0 && crtc->height > 0 && fb_id != 0) {
            if ((uint32_t)found < max_count) {
                if (out_list) {
                    PlDrmCrtcInfo *dst = &out_list[found];
                    memset(dst, 0, sizeof(*dst));
                    dst->display_id = (uint32_t)found;
                    dst->crtc_id = crtc->crtc_id;
                    dst->width = crtc->width;
                    dst->height = crtc->height;
                    uint32_t vrefresh = crtc->mode.vrefresh;
                    dst->refresh_mhz = (vrefresh >= 15 && vrefresh <= 360) ? (vrefresh * 1000U) : 60000U;
                    snprintf(dst->name, sizeof(dst->name), "DRM-CRTC-%u", crtc->crtc_id);
                }
                if (out_fb_ids) {
                    out_fb_ids[found] = fb_id;
                }
                found++;
            }
        }
        drmModeFreeCrtc(crtc);
    }
    drmModeFreeResources(res);
    return found;
}

static int pl_kms_try_open_card(const char *path) {
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0) {
        fd = open(path, O_RDWR | O_CLOEXEC);
    }
    if (fd < 0) {
        return -1;
    }
    (void)drmSetClientCap(fd, DRM_CLIENT_CAP_UNIVERSAL_PLANES, 1);
    (void)drmSetClientCap(fd, DRM_CLIENT_CAP_ATOMIC, 1);
    PlDrmCrtcInfo tmp[4];
    int count = pl_kms_enumerate_active_crtcs(fd, tmp, 4, NULL);
    if (count > 0) {
        return fd;
    }
    close(fd);
    return -1;
}

PlDrmKmsCapture *pl_drm_kms_open(const char *card_path_opt, char *err_buf, size_t err_cap) {
    int fd = -1;
    char chosen[64];
    memset(chosen, 0, sizeof(chosen));

    if (card_path_opt && card_path_opt[0] != '\0') {
        fd = pl_kms_try_open_card(card_path_opt);
        if (fd < 0) {
            pl_kms_set_err(err_buf, err_cap, "failed to open active DRM KMS card %s: %s",
                           card_path_opt, strerror(errno));
            return NULL;
        }
        snprintf(chosen, sizeof(chosen), "%s", card_path_opt);
    } else {
        for (int idx = 0; idx < 8; idx++) {
            char cand[64];
            snprintf(cand, sizeof(cand), "/dev/dri/card%d", idx);
            fd = pl_kms_try_open_card(cand);
            if (fd >= 0) {
                snprintf(chosen, sizeof(chosen), "%s", cand);
                break;
            }
        }
        if (fd < 0) {
            pl_kms_set_err(
                err_buf, err_cap,
                "no active DRM/KMS framebuffer found on /dev/dri/card0..7 (needs CAP_SYS_ADMIN / video group)"
            );
            return NULL;
        }
    }

    PlDrmKmsCapture *cap = (PlDrmKmsCapture *)calloc(1, sizeof(PlDrmKmsCapture));
    if (!cap) {
        close(fd);
        pl_kms_set_err(err_buf, err_cap, "out of memory allocating PlDrmKmsCapture");
        return NULL;
    }
    cap->card_fd = fd;
    snprintf(cap->card_path, sizeof(cap->card_path), "%s", chosen);
    return cap;
}

const char *pl_drm_kms_card_path(const PlDrmKmsCapture *cap) {
    return cap ? cap->card_path : "";
}

int pl_drm_kms_list_crtcs(
    PlDrmKmsCapture *cap,
    PlDrmCrtcInfo *out_list,
    uint32_t max_count
) {
    if (!cap || cap->card_fd < 0) {
        return -1;
    }
    return pl_kms_enumerate_active_crtcs(cap->card_fd, out_list, max_count, NULL);
}

int pl_drm_kms_grab_frame(
    PlDrmKmsCapture *cap,
    uint32_t display_index,
    PlDmaBufDesc *out_desc,
    int32_t out_owned_fds[4],
    uint32_t *out_num_owned_fds,
    uint8_t **out_mmap_ptr,
    size_t *out_mmap_len,
    char *err_buf,
    size_t err_cap
) {
    if (!cap || cap->card_fd < 0 || !out_desc || !out_owned_fds || !out_num_owned_fds ||
        !out_mmap_ptr || !out_mmap_len) {
        pl_kms_set_err(err_buf, err_cap, "invalid arguments to pl_drm_kms_grab_frame");
        return -1;
    }

    memset(out_desc, 0, sizeof(*out_desc));
    for (int i = 0; i < 4; i++) {
        out_desc->fds[i] = -1;
        out_owned_fds[i] = -1;
    }
    *out_num_owned_fds = 0;
    *out_mmap_ptr = NULL;
    *out_mmap_len = 0;

    PlDrmCrtcInfo crtcs[8];
    uint32_t fb_ids[8];
    int count = pl_kms_enumerate_active_crtcs(cap->card_fd, crtcs, 8, fb_ids);
    if (count <= 0) {
        pl_kms_set_err(err_buf, err_cap, "no active KMS CRTC framebuffer available");
        return 0;
    }
    uint32_t idx = display_index < (uint32_t)count ? display_index : 0U;
    uint32_t fb_id = fb_ids[idx];

    /* Preferred path: drmModeGetFB2 -> zero-copy DMA-BUF export via drmPrimeHandleToFD */
    drmModeFB2Ptr fb2 = drmModeGetFB2(cap->card_fd, fb_id);
    if (fb2) {
        uint32_t planes = 0;
        for (uint32_t p = 0; p < 4; p++) {
            if (fb2->handles[p] != 0) {
                planes = p + 1;
            }
        }
        int prime_ok = (planes > 0);
        uint32_t owned_count = 0;
        for (uint32_t p = 0; p < planes && prime_ok; p++) {
            int dmabuf_fd = -1;
            /* Re-use already exported fd when multiple planes share the same GEM handle. */
            for (uint32_t prev = 0; prev < p; prev++) {
                if (fb2->handles[prev] == fb2->handles[p]) {
                    dmabuf_fd = out_desc->fds[prev];
                    break;
                }
            }
            if (dmabuf_fd < 0) {
                int rc = drmPrimeHandleToFD(cap->card_fd, fb2->handles[p], DRM_CLOEXEC, &dmabuf_fd);
                if (rc != 0 || dmabuf_fd < 0) {
                    rc = drmPrimeHandleToFD(
                        cap->card_fd, fb2->handles[p], DRM_CLOEXEC | DRM_RDWR, &dmabuf_fd
                    );
                }
                if (rc != 0 || dmabuf_fd < 0) {
                    prime_ok = 0;
                    break;
                }
                out_owned_fds[owned_count++] = dmabuf_fd;
            }
            out_desc->fds[p] = dmabuf_fd;
            out_desc->offsets[p] = fb2->offsets[p];
            out_desc->strides[p] = fb2->pitches[p];
            /* Semi-planar 4:2:0 chroma plane (NV12 / P010 plane 1) is half height. */
            uint32_t plane_h = fb2->height;
            if (p > 0 && (fb2->pixel_format == DRM_FORMAT_NV12 || fb2->pixel_format == DRM_FORMAT_P010)) {
                plane_h = (fb2->height + 1U) / 2U;
            }
            out_desc->sizes[p] = fb2->pitches[p] * plane_h;
        }
        uint32_t saved_handles[4] = {
            fb2->handles[0], fb2->handles[1], fb2->handles[2], fb2->handles[3]
        };
        if (prime_ok) {
            out_desc->width = fb2->width;
            out_desc->height = fb2->height;
            out_desc->drm_fourcc = fb2->pixel_format;
            out_desc->num_planes = planes;
            out_desc->modifier =
                (fb2->flags & DRM_MODE_FB_MODIFIERS) ? fb2->modifier : DRM_FORMAT_MOD_INVALID;
            out_desc->data_type = 0; /* DmaBuf */
            *out_num_owned_fds = owned_count;
            pl_kms_close_gem_handles(cap->card_fd, saved_handles, 4);
            drmModeFreeFB2(fb2);
            return 1;
        }
        /* Clean up any partial prime fds before falling back to drmModeGetFB */
        for (uint32_t k = 0; k < owned_count; k++) {
            if (out_owned_fds[k] >= 0) {
                close(out_owned_fds[k]);
                out_owned_fds[k] = -1;
            }
        }
        pl_kms_close_gem_handles(cap->card_fd, saved_handles, 4);
        drmModeFreeFB2(fb2);
    }

    /* Fallback path: legacy drmModeGetFB (PRIME export or MAP_DUMB CPU readback for VMs) */
    drmModeFBPtr fb = drmModeGetFB(cap->card_fd, fb_id);
    if (!fb) {
        pl_kms_set_err(err_buf, err_cap, "drmModeGetFB(%u) failed: %s", fb_id, strerror(errno));
        return -1;
    }
    if (fb->handle == 0 || fb->width == 0 || fb->height == 0 || fb->pitch == 0) {
        drmModeFreeFB(fb);
        pl_kms_set_err(
            err_buf, err_cap,
            "DRM framebuffer %u returned handle=0 (requires CAP_SYS_ADMIN to inspect foreign KMS fbs)",
            fb_id
        );
        return -1;
    }

    uint32_t fourcc = (fb->bpp == 32 && fb->depth == 32) ? DRM_FORMAT_ARGB8888 : DRM_FORMAT_XRGB8888;
    int dmabuf_fd = -1;
    int rc = drmPrimeHandleToFD(cap->card_fd, fb->handle, DRM_CLOEXEC, &dmabuf_fd);
    if (rc != 0 || dmabuf_fd < 0) {
        rc = drmPrimeHandleToFD(cap->card_fd, fb->handle, DRM_CLOEXEC | DRM_RDWR, &dmabuf_fd);
    }
    if (rc == 0 && dmabuf_fd >= 0) {
        out_desc->width = fb->width;
        out_desc->height = fb->height;
        out_desc->drm_fourcc = fourcc;
        out_desc->num_planes = 1;
        out_desc->modifier = DRM_FORMAT_MOD_INVALID;
        out_desc->fds[0] = dmabuf_fd;
        out_desc->offsets[0] = 0;
        out_desc->strides[0] = fb->pitch;
        out_desc->sizes[0] = fb->pitch * fb->height;
        out_desc->data_type = 0; /* DmaBuf */
        out_owned_fds[0] = dmabuf_fd;
        *out_num_owned_fds = 1;
        uint32_t hs[4] = {fb->handle, 0, 0, 0};
        pl_kms_close_gem_handles(cap->card_fd, hs, 1);
        drmModeFreeFB(fb);
        return 1;
    }

    /* Final fallback: MAP_DUMB linear mmap (for simpledrm / bochs / qxl without PRIME export) */
    struct drm_mode_map_dumb map_req;
    memset(&map_req, 0, sizeof(map_req));
    map_req.handle = fb->handle;
    if (drmIoctl(cap->card_fd, DRM_IOCTL_MODE_MAP_DUMB, &map_req) == 0) {
        size_t map_len = (size_t)fb->pitch * (size_t)fb->height;
        void *mapped = mmap(NULL, map_len, PROT_READ, MAP_SHARED, cap->card_fd, map_req.offset);
        uint32_t hs[4] = {fb->handle, 0, 0, 0};
        pl_kms_close_gem_handles(cap->card_fd, hs, 1);
        if (mapped != MAP_FAILED) {
            out_desc->width = fb->width;
            out_desc->height = fb->height;
            out_desc->drm_fourcc = fourcc;
            out_desc->num_planes = 1;
            out_desc->modifier = DRM_FORMAT_MOD_INVALID;
            out_desc->strides[0] = fb->pitch;
            out_desc->sizes[0] = (uint32_t)map_len;
            out_desc->data_type = 2; /* MemPtr */
            out_desc->cpu_ptr = (const uint8_t *)mapped;
            out_desc->cpu_ptrs[0] = (const uint8_t *)mapped;
            *out_mmap_ptr = (uint8_t *)mapped;
            *out_mmap_len = map_len;
            drmModeFreeFB(fb);
            return 1;
        }
    } else {
        uint32_t hs[4] = {fb->handle, 0, 0, 0};
        pl_kms_close_gem_handles(cap->card_fd, hs, 1);
    }

    drmModeFreeFB(fb);
    pl_kms_set_err(err_buf, err_cap, "unable to export or map DRM framebuffer %u: %s",
                   fb_id, strerror(errno));
    return -1;
}

void pl_drm_kms_release_frame(
    const int32_t owned_fds[4],
    uint32_t num_owned_fds,
    uint8_t *mmap_ptr,
    size_t mmap_len
) {
    if (mmap_ptr && mmap_len > 0) {
        munmap(mmap_ptr, mmap_len);
    }
    if (owned_fds) {
        for (uint32_t i = 0; i < num_owned_fds && i < 4; i++) {
            if (owned_fds[i] >= 0) {
                close(owned_fds[i]);
            }
        }
    }
}

void pl_drm_kms_destroy(PlDrmKmsCapture *cap) {
    if (!cap) {
        return;
    }
    if (cap->card_fd >= 0) {
        close(cap->card_fd);
        cap->card_fd = -1;
    }
    free(cap);
}
