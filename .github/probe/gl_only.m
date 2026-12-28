// Jojal 없이 OpenGL과 malloc만으로 같은 메모리 오류가 나는지 본다.
// 한 스레드는 1080p 텍스처를 새로 만들어 그리고, 다른 스레드는 libwebrtc의 I420Buffer와 같은 방식
// (앞 8바이트에 원래 주소를 적어 두는 정렬된 버퍼)으로 3.1MB를 만들고 버린다. 두 스레드는 메모리를 나누지 않는다.
#define GL_SILENCE_DEPRECATION 1
#import <Cocoa/Cocoa.h>
#import <OpenGL/gl3.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>

static atomic_bool stop;
static atomic_long made;

static void *buffers(void *unused) {
  const size_t size = 1920 * 1080 * 3 / 2;
  while (!atomic_load(&stop)) {
    void *raw = malloc(size + 63 + sizeof(uintptr_t));
    uint8_t *p = (uint8_t *)(((uintptr_t)raw + sizeof(uintptr_t) + 63) & ~(uintptr_t)63);
    ((uintptr_t *)p)[-1] = (uintptr_t)raw;
    memset(p, 100, size);
    usleep(3000);
    uintptr_t header = ((uintptr_t *)p)[-1];
    if (header != (uintptr_t)raw) {
      fprintf(stderr, "HEADER raw=%p now=%#lx after %ld buffers\n", raw, header, atomic_load(&made));
      abort();
    }
    free(raw);
    atomic_fetch_add(&made, 1);
    usleep(10000);
  }
  return NULL;
}

static GLuint shader(GLenum kind, const char *src) {
  GLuint s = glCreateShader(kind);
  glShaderSource(s, 1, &src, NULL);
  glCompileShader(s);
  return s;
}

int main(int argc, char **argv) {
  @autoreleasepool {
    BOOL window = argc > 1 && strcmp(argv[1], "fbo");
    BOOL resize = window && !strncmp(argv[1], "resize", 6);
    BOOL tell = window && !strcmp(argv[1], "resize-update");
    int seconds = argc > 2 ? atoi(argv[2]) : 20;
    NSOpenGLPixelFormatAttribute attrs[] = {NSOpenGLPFAOpenGLProfile, NSOpenGLProfileVersion3_2Core,
        NSOpenGLPFAColorSize, 24, NSOpenGLPFAAlphaSize, 8, NSOpenGLPFAStencilSize, 8,
        NSOpenGLPFADoubleBuffer, NSOpenGLPFAAllowOfflineRenderers, 0};
    NSOpenGLPixelFormat *format = [[NSOpenGLPixelFormat alloc] initWithAttributes:attrs];
    NSOpenGLContext *gl = [[NSOpenGLContext alloc] initWithFormat:format shareContext:nil];
    int W = 1100, H = 642;
    NSWindow *win = nil;
    if (window) {
      [NSApplication sharedApplication];
      [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
      NSWindow *w = [[NSWindow alloc] initWithContentRect:NSMakeRect(50, 50, W, H)
          styleMask:NSWindowStyleMaskTitled backing:NSBackingStoreBuffered defer:NO];
      [NSApp finishLaunching];
      [w makeKeyAndOrderFront:nil];
      [w.contentView setWantsBestResolutionOpenGLSurface:YES];
      [w.contentView setWantsLayer:YES];
      win = w;
      [gl setView:w.contentView];
    }
    [gl makeCurrentContext];
    [gl update];
    printf("renderer %s, %s\n", glGetString(GL_RENDERER), glGetString(GL_VERSION));
    GLuint fbo = 0, target;
    if (!window) {
      glGenTextures(1, &target);
      glBindTexture(GL_TEXTURE_2D, target);
      glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA8, W, H, 0, GL_RGBA, GL_UNSIGNED_BYTE, NULL);
      glGenFramebuffers(1, &fbo);
      glBindFramebuffer(GL_FRAMEBUFFER, fbo);
      glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, target, 0);
    }
    GLuint program = glCreateProgram();
    glAttachShader(program, shader(GL_VERTEX_SHADER,
        "#version 150\nin vec2 c; out vec2 uv; void main(){ uv=c*0.5+0.5; gl_Position=vec4(c,0,1); }"));
    glAttachShader(program, shader(GL_FRAGMENT_SHADER,
        "#version 150\nin vec2 uv; uniform sampler2D t; out vec4 o; void main(){ o=texture(t,uv); }"));
    glLinkProgram(program);
    glUseProgram(program);
    GLuint vao, vbo;
    const float corners[] = {-1, -1, 3, -1, -1, 3};
    glGenVertexArrays(1, &vao);
    glBindVertexArray(vao);
    glGenBuffers(1, &vbo);
    glBindBuffer(GL_ARRAY_BUFFER, vbo);
    glBufferData(GL_ARRAY_BUFFER, sizeof corners, corners, GL_STATIC_DRAW);
    glEnableVertexAttribArray(0);
    glVertexAttribPointer(0, 2, GL_FLOAT, GL_FALSE, 0, 0);
    glViewport(0, 0, W, H);

    pthread_t t;
    pthread_create(&t, NULL, buffers, NULL);
    NSDate *end = [NSDate dateWithTimeIntervalSinceNow:seconds];
    long frames = 0;
    GLuint old = 0;
    while ([end timeIntervalSinceNow] > 0) {
      @autoreleasepool {
        size_t bytes = 1920 * 1080 * 4;
        uint8_t *rgba = malloc(bytes);
        memset(rgba, (int)(frames & 255), bytes);
        GLuint tex;
        glGenTextures(1, &tex);
        glBindTexture(GL_TEXTURE_2D, tex);
        glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA8, 1920, 1080, 0, GL_RGBA, GL_UNSIGNED_BYTE, NULL);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
        glTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, 1920, 1080, GL_RGBA, GL_UNSIGNED_BYTE, rgba);
        free(rgba);
        if (resize && frames % 20 == 10) {
          W = W == 1100 ? 700 : 1100;
          [win setContentSize:NSMakeSize(W, H)];
          if (tell) [gl update];
        }
        glViewport(0, 0, W, H);
        glClearColor(0xED / 255.0, 0xF2 / 255.0, 0xEF / 255.0, 1);
        glClear(GL_COLOR_BUFFER_BIT);
        glDrawArrays(GL_TRIANGLES, 0, 3);
        if (window) {
          [gl flushBuffer];
          NSEvent *e;
          while ((e = [NSApp nextEventMatchingMask:NSEventMaskAny untilDate:nil
              inMode:NSDefaultRunLoopMode dequeue:YES])) [NSApp sendEvent:e];
        } else {
          glFinish();
        }
        if (old) glDeleteTextures(1, &old);
        old = tex;
        frames++;
      }
    }
    atomic_store(&stop, true);
    pthread_join(t, NULL);
    printf("ok frames=%ld buffers=%ld glerror=%#x\n", frames, atomic_load(&made), glGetError());
  }
  return 0;
}
