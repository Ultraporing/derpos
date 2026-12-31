/* OpenGL ES without a window system: a GBM device on the render node, a framebuffer object, one triangle, read back.
 * Usage: eglrender [render node]. Exit 0 and "eglrender: OK" only if the pixels are right. */
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES2/gl2.h>
#include <gbm.h>

static void fail(const char *what) {
    printf("eglrender: %s (EGL 0x%x)\n", what, (unsigned)eglGetError());
    exit(1);
}

static GLuint shader(GLenum kind, const char *source) {
    GLuint s = glCreateShader(kind);
    GLint ok = 0;
    glShaderSource(s, 1, &source, 0);
    glCompileShader(s);
    glGetShaderiv(s, GL_COMPILE_STATUS, &ok);
    if (!ok)
        fail("shader does not compile");
    return s;
}

int main(int argc, char **argv) {
    const char *node = argc > 1 ? argv[1] : "/dev/dri/renderD128";
    int fd = open(node, O_RDWR | O_CLOEXEC);
    if (fd < 0)
        fail("cannot open the render node");
    struct gbm_device *gbm = gbm_create_device(fd);
    if (!gbm)
        fail("gbm_create_device failed");
    EGLDisplay display = eglGetPlatformDisplay(EGL_PLATFORM_GBM_KHR, gbm, 0);
    if (display == EGL_NO_DISPLAY || !eglInitialize(display, 0, 0))
        fail("no EGL display");
    eglBindAPI(EGL_OPENGL_ES_API);
    EGLint attributes[] = {EGL_CONTEXT_CLIENT_VERSION, 2, EGL_NONE};
    EGLContext context = eglCreateContext(display, EGL_NO_CONFIG_KHR, EGL_NO_CONTEXT, attributes);
    if (context == EGL_NO_CONTEXT || !eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, context))
        fail("no context");
    printf("eglrender: renderer %s\n", glGetString(GL_RENDERER));

    GLuint framebuffer, color;
    glGenRenderbuffers(1, &color);
    glBindRenderbuffer(GL_RENDERBUFFER, color);
    glRenderbufferStorage(GL_RENDERBUFFER, GL_RGB565, 64, 64);
    glGenFramebuffers(1, &framebuffer);
    glBindFramebuffer(GL_FRAMEBUFFER, framebuffer);
    glFramebufferRenderbuffer(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_RENDERBUFFER, color);
    if (glCheckFramebufferStatus(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE)
        fail("framebuffer incomplete");
    glViewport(0, 0, 64, 64);
    glClearColor(0, 0, 1, 1);
    glClear(GL_COLOR_BUFFER_BIT);

    GLuint program = glCreateProgram();
    const char *vertex = "attribute vec2 p; void main() { gl_Position = vec4(p, 0., 1.); }";
    const char *fragment = "void main() { gl_FragColor = vec4(0., 1., 0., 1.); }";
    glAttachShader(program, shader(GL_VERTEX_SHADER, vertex));
    glAttachShader(program, shader(GL_FRAGMENT_SHADER, fragment));
    glBindAttribLocation(program, 0, "p");
    glLinkProgram(program);
    glUseProgram(program);
    /* the lower left half */
    static const GLfloat corners[] = {-1, -1, 1, -1, -1, 1};
    glVertexAttribPointer(0, 2, GL_FLOAT, GL_FALSE, 0, corners);
    glEnableVertexAttribArray(0);
    glDrawArrays(GL_TRIANGLES, 0, 3);

    unsigned char inside[4], outside[4];
    glReadPixels(8, 8, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, inside);
    glReadPixels(56, 56, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, outside);
    if (glGetError() != GL_NO_ERROR || inside[1] < 200 || inside[2] > 50 || outside[2] < 200 || outside[1] > 50) {
        printf("eglrender: wrong pixels %u %u %u and %u %u %u\n", inside[0], inside[1], inside[2], outside[0],
               outside[1], outside[2]);
        return 1;
    }
    eglTerminate(display);
    printf("eglrender: OK\n");
    return 0;
}
