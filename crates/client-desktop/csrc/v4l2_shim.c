#define _POSIX_C_SOURCE 200809L
#include <errno.h>
#include <fcntl.h>
#include <linux/videodev2.h>
#include <poll.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>

#define PL_V4L2_MAX_BUFS 4
#define PL_V4L2_FMT_YUYV 1
#define PL_V4L2_FMT_NV12 2

typedef struct PlV4l2Cam {
    int fd;
    uint32_t width;
    uint32_t height;
    int fmt_kind;
    int streaming;
    uint32_t num_bufs;
    void *buf_ptrs[PL_V4L2_MAX_BUFS];
    size_t buf_lens[PL_V4L2_MAX_BUFS];
} PlV4l2Cam;

static int xioctl(int fd, unsigned long req, void *arg) {
    int r;
    do {
        r = ioctl(fd, req, arg);
    } while (r == -1 && errno == EINTR);
    return r;
}

void pl_v4l2_close(PlV4l2Cam *cam) {
    if (!cam) return;
    if (cam->streaming && cam->fd >= 0) {
        enum v4l2_buf_type bt = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        (void)xioctl(cam->fd, VIDIOC_STREAMOFF, &bt);
        cam->streaming = 0;
    }
    for (uint32_t i = 0; i < cam->num_bufs; ++i) {
        if (cam->buf_ptrs[i] && cam->buf_ptrs[i] != MAP_FAILED) {
            munmap(cam->buf_ptrs[i], cam->buf_lens[i]);
        }
    }
    if (cam->fd >= 0) {
        close(cam->fd);
    }
    free(cam);
}

PlV4l2Cam *pl_v4l2_open(
    const char *dev_path,
    uint32_t req_w,
    uint32_t req_h,
    uint32_t *out_w,
    uint32_t *out_h,
    uint32_t *out_bytesperline,
    int *out_fmt_kind
) {
    if (!dev_path || !out_w || !out_h || !out_bytesperline || !out_fmt_kind) return NULL;

    int fd = open(dev_path, O_RDWR | O_NONBLOCK | O_CLOEXEC);
    if (fd < 0) return NULL;

    struct v4l2_capability cap;
    memset(&cap, 0, sizeof(cap));
    if (xioctl(fd, VIDIOC_QUERYCAP, &cap) < 0) {
        close(fd);
        return NULL;
    }
    uint32_t caps = (cap.capabilities & V4L2_CAP_DEVICE_CAPS) ? cap.device_caps : cap.capabilities;
    if (!(caps & V4L2_CAP_VIDEO_CAPTURE) || !(caps & V4L2_CAP_STREAMING)) {
        close(fd);
        return NULL;
    }

    int chosen_kind = 0;
    uint32_t actual_w = 0;
    uint32_t actual_h = 0;
    uint32_t actual_bpl = 0;
    const uint32_t try_fmts[2] = { V4L2_PIX_FMT_YUYV, V4L2_PIX_FMT_NV12 };
    const int try_kinds[2] = { PL_V4L2_FMT_YUYV, PL_V4L2_FMT_NV12 };

    for (int f = 0; f < 2; ++f) {
        struct v4l2_format fmt;
        memset(&fmt, 0, sizeof(fmt));
        fmt.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        fmt.fmt.pix.width = req_w;
        fmt.fmt.pix.height = req_h;
        fmt.fmt.pix.pixelformat = try_fmts[f];
        fmt.fmt.pix.field = V4L2_FIELD_NONE;
        if (xioctl(fd, VIDIOC_S_FMT, &fmt) == 0 && fmt.fmt.pix.pixelformat == try_fmts[f]) {
            actual_w = fmt.fmt.pix.width;
            actual_h = fmt.fmt.pix.height;
            actual_bpl = fmt.fmt.pix.bytesperline;
            chosen_kind = try_kinds[f];
            break;
        }
    }
    if (chosen_kind == 0 || actual_w < 64 || actual_h < 64 || actual_w > 4096 || actual_h > 2160) {
        close(fd);
        return NULL;
    }
    if (actual_bpl == 0) {
        actual_bpl = (chosen_kind == PL_V4L2_FMT_YUYV) ? (actual_w * 2) : actual_w;
    }

    struct v4l2_requestbuffers req;
    memset(&req, 0, sizeof(req));
    req.count = PL_V4L2_MAX_BUFS;
    req.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    req.memory = V4L2_MEMORY_MMAP;
    if (xioctl(fd, VIDIOC_REQBUFS, &req) < 0 || req.count < 2) {
        close(fd);
        return NULL;
    }
    if (req.count > PL_V4L2_MAX_BUFS) req.count = PL_V4L2_MAX_BUFS;

    PlV4l2Cam *cam = (PlV4l2Cam *)calloc(1, sizeof(PlV4l2Cam));
    if (!cam) {
        close(fd);
        return NULL;
    }
    cam->fd = fd;
    cam->width = actual_w;
    cam->height = actual_h;
    cam->fmt_kind = chosen_kind;
    cam->num_bufs = req.count;

    for (uint32_t i = 0; i < cam->num_bufs; ++i) {
        struct v4l2_buffer buf;
        memset(&buf, 0, sizeof(buf));
        buf.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
        buf.memory = V4L2_MEMORY_MMAP;
        buf.index = i;
        if (xioctl(fd, VIDIOC_QUERYBUF, &buf) < 0) {
            pl_v4l2_close(cam);
            return NULL;
        }
        void *ptr = mmap(NULL, buf.length, PROT_READ | PROT_WRITE, MAP_SHARED, fd, (off_t)buf.m.offset);
        if (ptr == MAP_FAILED) {
            pl_v4l2_close(cam);
            return NULL;
        }
        cam->buf_ptrs[i] = ptr;
        cam->buf_lens[i] = buf.length;

        if (xioctl(fd, VIDIOC_QBUF, &buf) < 0) {
            pl_v4l2_close(cam);
            return NULL;
        }
    }

    enum v4l2_buf_type bt = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    if (xioctl(fd, VIDIOC_STREAMON, &bt) < 0) {
        pl_v4l2_close(cam);
        return NULL;
    }
    cam->streaming = 1;

    *out_w = actual_w;
    *out_h = actual_h;
    *out_bytesperline = actual_bpl;
    *out_fmt_kind = chosen_kind;
    return cam;
}

/* Returns: >0 bytes copied into `dst`, 0 on timeout (no frame ready yet), -1 on fatal error. */
int pl_v4l2_grab_frame(
    PlV4l2Cam *cam,
    uint8_t *dst,
    size_t dst_cap,
    int timeout_ms
) {
    if (!cam || !dst || cam->fd < 0 || !cam->streaming) return -1;

    struct pollfd pfd;
    pfd.fd = cam->fd;
    pfd.events = POLLIN;
    pfd.revents = 0;
    int pr = poll(&pfd, 1, timeout_ms);
    if (pr == 0) return 0;
    if (pr < 0) {
        return (errno == EINTR) ? 0 : -1;
    }

    struct v4l2_buffer buf;
    memset(&buf, 0, sizeof(buf));
    buf.type = V4L2_BUF_TYPE_VIDEO_CAPTURE;
    buf.memory = V4L2_MEMORY_MMAP;
    if (xioctl(cam->fd, VIDIOC_DQBUF, &buf) < 0) {
        if (errno == EAGAIN) return 0;
        return -1;
    }

    int copied = -1;
    if (buf.index < cam->num_bufs && cam->buf_ptrs[buf.index]) {
        size_t len = buf.bytesused;
        if (len > cam->buf_lens[buf.index]) len = cam->buf_lens[buf.index];
        if (len > dst_cap) len = dst_cap;
        memcpy(dst, cam->buf_ptrs[buf.index], len);
        copied = (int)len;
    }

    if (xioctl(cam->fd, VIDIOC_QBUF, &buf) < 0) {
        return -1;
    }
    return copied;
}
