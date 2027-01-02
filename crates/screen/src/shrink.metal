#include <metal_stdlib>
using namespace metal;

struct Sizes {
    uint from_width;
    // 원본의 한 줄이 차지하는 픽셀 수
    uint stride;
    uint to_width;
    uint down_count;
    uint across_count;
};

// 세로로 섞는다: 너비는 원본, 높이는 줄인 뒤.
kernel void down(device const uchar4 *from [[buffer(0)]],
                 device half4 *middle [[buffer(1)]],
                 constant Sizes &sizes [[buffer(2)]],
                 device const uint *firsts [[buffer(3)]],
                 device const float *shares [[buffer(4)]],
                 uint2 at [[thread_position_in_grid]]) {
    float4 sum = 0;
    for (uint i = 0; i < sizes.down_count; i++) {
        uint line = firsts[at.y] + i;
        sum += float4(from[line * sizes.stride + at.x]) * shares[at.y * sizes.down_count + i];
    }
    middle[at.y * sizes.from_width + at.x] = half4(sum);
}

// 가로로 섞는다.
kernel void across(device const half4 *middle [[buffer(0)]],
                   device uchar4 *to [[buffer(1)]],
                   constant Sizes &sizes [[buffer(2)]],
                   device const uint *firsts [[buffer(3)]],
                   device const float *shares [[buffer(4)]],
                   uint2 at [[thread_position_in_grid]]) {
    float4 sum = 0.5;
    for (uint i = 0; i < sizes.across_count; i++) {
        uint cell = firsts[at.x] + i;
        sum += float4(middle[at.y * sizes.from_width + cell]) * shares[at.x * sizes.across_count + i];
    }
    to[at.y * sizes.to_width + at.x] = uchar4(clamp(sum, 0.0, 255.0));
}
