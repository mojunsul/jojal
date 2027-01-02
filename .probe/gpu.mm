// 색 되살리기에 드는 GPU 시간: 예전 셰이더와 새 셰이더를 같은 크기로
#import <Metal/Metal.h>
#import <Foundation/Foundation.h>
#include <vector>
#include <algorithm>
#include <cstdio>
static NSString*src=@R"(
#include <metal_stdlib>
using namespace metal;
struct O{float4 p[[position]];};
vertex O v(uint i[[vertex_id]]){float2 c[3]={{-1,-1},{3,-1},{-1,3}};return{float4(c[i],0,1)};}
constexpr sampler L(filter::linear,address::clamp_to_edge);
fragment float4 old(O o[[stage_in]],texture2d<float> y[[texture(0)]],texture2d<float> u[[texture(1)]],texture2d<float> v[[texture(2)]]){
 float2 a=o.p.xy,h=a*.5/float2(u.get_width(),u.get_height());float l=1.164383*(y.sample(L,a/float2(y.get_width(),y.get_height())).r-16./255.),U=u.sample(L,h).r-128./255.,V=v.sample(L,h).r-128./255.;
 return float4(l+1.596027*V,l-.391762*U-.812968*V,l+2*U,1);}
fragment float4 now(O o[[stage_in]],texture2d<float> luma[[texture(0)]],texture2d<float> cu[[texture(1)]],texture2d<float> cv[[texture(2)]]){
 int2 at=int2(o.p.xy),cell=at/2,end=int2(cu.get_width(),cu.get_height())-1;float2 inside=float2(at-cell*2)*.5-.25,size=float2(luma.get_width(),luma.get_height());
 float y=luma.read(uint2(at)).r;float3 near=0,mean=0,both=0;float2 low=1,high=0;
 for(int i=0;i<9;i++){int2 m=int2(i%3,i/3)-1,c=clamp(cell+m,int2(0),end);float l=luma.sample(L,float2(c*2+1)/size).r;float3 s=float3(cu.read(uint2(c)).r,cv.read(uint2(c)).r,l);
  float2 d=abs(float2(m)-inside),line=max(1-d,0.f),far=max(1.5-d,0.f),curve=select(.5*far*far,.75-d*d,d<.5);near+=line.x*line.y*s;mean+=curve.x*curve.y*s;both+=curve.x*curve.y*s*l;low=min(low,s.xy);high=max(high,s.xy);}
 float3 sp=both-mean*mean.z;float2 uv=near.xy+sp.xy/(sp.z+16./65025.)*(y-near.z),ov=.5*(high-low);uv=clamp(uv,max(low-ov,0.f),min(high+ov,1.f))-128./255.;y=1.164383*(y-16./255.);
 return float4(y+1.596027*uv.y,y-.391762*uv.x-.812968*uv.y,y+2*uv.x,1);}
fragment float4 four(O o[[stage_in]],texture2d<float> luma[[texture(0)]],texture2d<float> cu[[texture(1)]],texture2d<float> cv[[texture(2)]]){
 int2 at=int2(o.p.xy),cell=at/2,end=int2(cu.get_width(),cu.get_height())-1,side=(at&1)*2-1;float2 size=float2(luma.get_width(),luma.get_height());
 float y=luma.read(uint2(at)).r;float3 mean=0,both=0;float2 low=1,high=0;
 for(int j=0;j<2;j++)for(int i=0;i<2;i++){int2 c=clamp(cell+side*int2(i,j),int2(0),end);float w=(i==0?.75:.25)*(j==0?.75:.25);float3 s=float3(cu.read(uint2(c)).r,cv.read(uint2(c)).r,luma.sample(L,float2(c*2+1)/size).r);mean+=w*s;both+=w*s.z*s;low=min(low,s.xy);high=max(high,s.xy);}
 float3 sp=both-mean*mean.z;float2 uv=mean.xy+sp.xy/(sp.z+16./65025.)*(y-mean.z),ov=.5*(high-low);uv=clamp(uv,max(low-ov,0.f),min(high+ov,1.f))-128./255.;y=1.164383*(y-16./255.);
 return float4(y+1.596027*uv.y,y-.391762*uv.x-.812968*uv.y,y+2*uv.x,1);}
)";
int main(){@autoreleasepool{
 id<MTLDevice> d=MTLCreateSystemDefaultDevice();NSError*e=nil;id<MTLLibrary> lib=[d newLibraryWithSource:src options:nil error:&e];if(!lib){puts(e.description.UTF8String);return 1;}
 printf("GPU %s\n",d.name.UTF8String);id<MTLCommandQueue> q=[d newCommandQueue];int W=1920,H=1080;
 auto tex=[&](int w,int h,MTLPixelFormat f,bool t){MTLTextureDescriptor*t_=[MTLTextureDescriptor texture2DDescriptorWithPixelFormat:f width:w height:h mipmapped:NO];t_.usage=MTLTextureUsageShaderRead|(t?MTLTextureUsageRenderTarget:0);t_.storageMode=t?MTLStorageModePrivate:MTLStorageModeShared;return [d newTextureWithDescriptor:t_];};
 id<MTLTexture> p[3]={tex(W,H,MTLPixelFormatR8Unorm,0),tex(W/2,H/2,MTLPixelFormatR8Unorm,0),tex(W/2,H/2,MTLPixelFormatR8Unorm,0)},out=tex(W,H,MTLPixelFormatRGBA8Unorm,1);
 for(int i=0;i<3;i++){int w=i?W/2:W,h=i?H/2:H;std::vector<uint8_t> b(w*h);for(auto&x:b)x=arc4random();[p[i] replaceRegion:MTLRegionMake2D(0,0,w,h) mipmapLevel:0 withBytes:b.data() bytesPerRow:w];}
 for(int round=0;round<3;round++)for(NSString*n in @[@"old",@"now",@"four"]){
  MTLRenderPipelineDescriptor*pd=[MTLRenderPipelineDescriptor new];pd.vertexFunction=[lib newFunctionWithName:@"v"];pd.fragmentFunction=[lib newFunctionWithName:n];pd.colorAttachments[0].pixelFormat=MTLPixelFormatRGBA8Unorm;id<MTLRenderPipelineState> ps=[d newRenderPipelineStateWithDescriptor:pd error:&e];
  std::vector<double> t;for(int i=0;i<120;i++)@autoreleasepool{id<MTLCommandBuffer> c=[q commandBuffer];MTLRenderPassDescriptor*rp=[MTLRenderPassDescriptor new];rp.colorAttachments[0].texture=out;rp.colorAttachments[0].loadAction=MTLLoadActionDontCare;rp.colorAttachments[0].storeAction=MTLStoreActionStore;
   id<MTLRenderCommandEncoder> r=[c renderCommandEncoderWithDescriptor:rp];[r setRenderPipelineState:ps];for(int k=0;k<3;k++)[r setFragmentTexture:p[k] atIndex:k];[r drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];[r endEncoding];[c commit];[c waitUntilCompleted];t.push_back((c.GPUEndTime-c.GPUStartTime)*1e3);}
  std::sort(t.begin(),t.end());printf("%s 1080p 한 장: 가운데 %.2fms, 가장 빠름 %.2fms, 95%% %.2fms\n",n.UTF8String,t[60],t[0],t[114]);}
}}
