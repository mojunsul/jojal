import Foundation
import VideoToolbox
import CoreMedia
// vt 파일.nv12 설정이름 Mbps 계획
let a = CommandLine.arguments
let sz = try! String(contentsOfFile: a[1] + ".size", encoding: .utf8).split(separator: " ").map { Int($0)! }
let (w, h, n) = (sz[0], sz[1], sz[2])
let raw = try! Data(contentsOf: URL(fileURLWithPath: a[1]), options: .alwaysMapped)
let fsz = w * h * 3 / 2
let mode = a[2], bps = Double(a[3])! * 1e6
var order: [Int] = []; var at = 0; var marks: [(String, Int, Int)] = []
for p in a[4].split(separator: ",") { let kv = p.split(separator: ":"); let s = order.count
  for _ in 0..<Int(Double(kv[1])! * 60) { if kv[0] == "move" { at = (at + 1) % n }; order.append(at) }
  marks.append((String(kv[0]), s, order.count)) }
let on = { (s: String) in mode.contains(s) }
var spec: [CFString: Any] = [kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder: true]
if on("low") { spec[kVTVideoEncoderSpecification_EnableLowLatencyRateControl] = true }
let attrs: [CFString: Any] = [kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, kCVPixelBufferWidthKey: w, kCVPixelBufferHeightKey: h, kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary]
var ses: VTCompressionSession?
let codec: CMVideoCodecType = on("hevc") ? kCMVideoCodecType_HEVC : kCMVideoCodecType_H264
var st = VTCompressionSessionCreate(allocator: nil, width: Int32(w), height: Int32(h), codecType: codec, encoderSpecification: spec as CFDictionary, imageBufferAttributes: attrs as CFDictionary, compressedDataAllocator: nil, outputCallback: nil, refcon: nil, compressionSessionOut: &ses)
guard let ses, st == 0 else { print("\(mode) 세션 실패 \(st)"); exit(0) }
var bad: [String] = []
func set(_ k: CFString, _ v: Any) { let r = VTSessionSetProperty(ses, key: k, value: v as CFTypeRef); if r != 0 { bad.append("\(k)=\(r)") } }
set(kVTCompressionPropertyKey_RealTime, true)
if on("hevc") { set(kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_HEVC_Main_AutoLevel) }
else if on("h52") { set(kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_High_5_2) }
else if on("b31") { set(kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_Baseline_3_1) }
else if on("high") { set(kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_ConstrainedHigh_AutoLevel) }
else { set(kVTCompressionPropertyKey_ProfileLevel, kVTProfileLevel_H264_ConstrainedBaseline_AutoLevel) }
set(kVTCompressionPropertyKey_AllowFrameReordering, false)
if on("cbr") { set(kVTCompressionPropertyKey_ConstantBitRate, bps) }
else if on("vbr") { set(kVTCompressionPropertyKey_VariableBitRate, bps) }
else { set(kVTCompressionPropertyKey_AverageBitRate, bps)
  if !on("nolimit") { let f = on("lim3") ? 3.0 : 1.5; set(kVTCompressionPropertyKey_DataRateLimits, [Int64(bps * f / 8), 1] as CFArray) } }
if on("e15") { set(kVTCompressionPropertyKey_ExpectedFrameRate, 15) }
if on("fps") { set(kVTCompressionPropertyKey_ExpectedFrameRate, 60) }
if let r = mode.range(of: "maxqp") { set(kVTCompressionPropertyKey_MaxAllowedFrameQP, Int(mode[r.upperBound...].prefix(2))!) }
if on("noaq") { set(kVTCompressionPropertyKey_SpatialAdaptiveQPLevel, kVTQPModulationLevel_Disable) }
if on("quality") { set(kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality, false) }
set(kVTCompressionPropertyKey_MaxKeyFrameInterval, 7200); set(kVTCompressionPropertyKey_MaxKeyFrameIntervalDuration, 240)
VTCompressionSessionPrepareToEncodeFrames(ses)
var hw: CFTypeRef?; withUnsafeMutablePointer(to: &hw) { _ = VTSessionCopyProperty(ses, key: kVTCompressionPropertyKey_UsingHardwareAcceleratedVideoEncoder, allocator: nil, valueOut: $0) }
var eid: CFTypeRef?; withUnsafeMutablePointer(to: &eid) { _ = VTSessionCopyProperty(ses, key: kVTCompressionPropertyKey_EncoderID, allocator: nil, valueOut: $0) }
var size = [Int](repeating: 0, count: order.count), db = [Double](repeating: .nan, count: order.count), lag = db
var dec: VTDecompressionSession?
let lock = NSLock(); let decq = DispatchQueue(label: "d")
func psnr(_ pb: CVPixelBuffer, _ idx: Int) -> Double {
  CVPixelBufferLockBaseAddress(pb, .readOnly); defer { CVPixelBufferUnlockBaseAddress(pb, .readOnly) }
  let b = CVPixelBufferGetBaseAddressOfPlane(pb, 0)!.assumingMemoryBound(to: UInt8.self), s = CVPixelBufferGetBytesPerRowOfPlane(pb, 0)
  var e = 0
  raw.withUnsafeBytes { r in let o = r.baseAddress!.assumingMemoryBound(to: UInt8.self) + idx * fsz
    var y = 0; while y < h { let p = b + y * s, q = o + y * w; var l: Int32 = 0; for x in 0..<w { let d = Int32(p[x]) - Int32(q[x]); l &+= d &* d }; e += Int(l); y += 2 } }
  return e == 0 ? 99 : 10 * log10(65025.0 * Double(w * (h / 2)) / Double(e))
}
let save = a.count > 5 ? a[5] : nil
var pool: [CVPixelBuffer] = []
for i in 0..<n { var pb: CVPixelBuffer?; CVPixelBufferCreate(nil, w, h, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, attrs as CFDictionary, &pb); let p = pb!
  CVPixelBufferLockBaseAddress(p, []); raw.withUnsafeBytes { r in let o = r.baseAddress! + i * fsz
    for (pl, off, rows) in [(0, 0, h), (1, w * h, h / 2)] { let d = CVPixelBufferGetBaseAddressOfPlane(p, pl)!, s = CVPixelBufferGetBytesPerRowOfPlane(p, pl); for y in 0..<rows { memcpy(d + y * s, o + off + y * w, w) } } }
  CVPixelBufferUnlockBaseAddress(p, []); pool.append(p) }
let t0 = DispatchTime.now().uptimeNanoseconds
for (i, f) in order.enumerated() {
  if on("f30") && i % 2 == 1 { continue }
  let due = t0 + UInt64(i) * 16_666_667; let now = DispatchTime.now().uptimeNanoseconds; if due > now { usleep(UInt32((due - now) / 1000)) }
  let s = DispatchTime.now().uptimeNanoseconds
  let r = VTCompressionSessionEncodeFrame(ses, imageBuffer: pool[f], presentationTimeStamp: CMTime(value: Int64(i), timescale: 60), duration: .invalid, frameProperties: nil, infoFlagsOut: nil) { status, _, sb in
    guard status == 0, let sb else { return }
    size[i] = CMSampleBufferGetTotalSampleSize(sb); lag[i] = Double(DispatchTime.now().uptimeNanoseconds - s) / 1e6
    decq.async {
      if dec == nil { VTDecompressionSessionCreate(allocator: nil, formatDescription: CMSampleBufferGetFormatDescription(sb)!, decoderSpecification: nil, imageBufferAttributes: [kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange] as CFDictionary, outputCallback: nil, decompressionSessionOut: &dec) }
      VTDecompressionSessionDecodeFrame(dec!, sampleBuffer: sb, flags: [], infoFlagsOut: nil) { _, _, img, _, _ in
        if let img, i % 3 == 0 || i < 30 || (i >= 120 && i < 180) { db[i] = psnr(img, f)
          if let save, i >= 120, i < 180 { CVPixelBufferLockBaseAddress(img, .readOnly); var d = Data(); for (pl, rows) in [(0, h), (1, h / 2)] { let b = CVPixelBufferGetBaseAddressOfPlane(img, pl)!, s = CVPixelBufferGetBytesPerRowOfPlane(img, pl); for y in 0..<rows { d.append(Data(bytes: b + y * s, count: w)) } }; CVPixelBufferUnlockBaseAddress(img, .readOnly); try? d.write(to: URL(fileURLWithPath: "\(save)-\(i)-\(f).nv12")) } } }
    } }
  if r != 0 { print("encode \(r)"); break }
}
VTCompressionSessionCompleteFrames(ses, untilPresentationTimeStamp: .invalid); decq.sync {}
if let dec { VTDecompressionSessionWaitForAsynchronousFrames(dec) }
var out = "\(mode) \(a[3])M hw=\(hw.map { "\($0)" } ?? "?") \(eid.map { "\($0)" } ?? "") 못정함=\(bad)\n  "
for (k, s, e) in marks { var t = s; while t < e { let r = t..<min(t + 60, e); let v = r.map { db[$0] }.filter { !$0.isNaN }; let m = v.isEmpty ? 0 : v.reduce(0, +) / Double(v.count)
  let l = r.map { lag[$0] }.filter { !$0.isNaN }
  out += String(format: "%@ %.1fdB(%.1f) %.2fM drop%d %.0fms | ", k == "move" ? "움직" : "멈춤", m, v.min() ?? 0, Double(r.map { size[$0] }.reduce(0, +)) * 8 / 1e6, r.filter { size[$0] == 0 }.count, l.reduce(0, +) / Double(max(l.count, 1))); t += 60 } }
print(out)
