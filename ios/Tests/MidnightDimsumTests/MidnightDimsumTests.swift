import MidnightDimsum
import XCTest

final class MidnightDimsumTests: XCTestCase {
  func testRustParity() throws {
    guard let directory = ProcessInfo.processInfo.environment["DIMSUM_REFERENCE"] else {
      throw XCTSkip("Run make ios-test to generate Rust reference images")
    }
    func bytes(_ name: String) throws -> [UInt8] {
      try Array(Data(contentsOf: URL(fileURLWithPath: "\(directory)/\(name).rgba")))
    }
    let input = try bytes("input")
    var pixels = input
    try MidnightDimsum.dim(width: 200, height: 120, rgba: &pixels)
    XCTAssertTrue(pixels == (try bytes("default")))
    pixels = input
    try MidnightDimsum.dim(
      width: 200, height: 120, rgba: &pixels, background: 0x13141b,
      text: 0xb8bec7, brightness: 0.8, redFilter: true)
    XCTAssertTrue(pixels == (try bytes("custom")))
  }

  func testInvalidInputPreservesPixels() throws {
    let original: [UInt8] = [255, 255, 255, 255]
    var pixels = original
    for (w, h) in [(0, 1), (-1, 1), (1, 2), (Int.max, 1), (0xffff_ffff, 0xffff_ffff)] {
      XCTAssertThrowsError(try MidnightDimsum.dim(width: w, height: h, rgba: &pixels))
    }
    for brightness in [Double.nan, .infinity, -0.1, 1.1] {
      XCTAssertThrowsError(
        try MidnightDimsum.dim(width: 1, height: 1, rgba: &pixels, brightness: brightness))
    }
    XCTAssertThrowsError(
      try MidnightDimsum.dim(width: 1, height: 1, rgba: &pixels, text: 0xff00_0000))
    XCTAssertEqual(pixels, original)
    try MidnightDimsum.dim(width: 1, height: 1, rgba: &pixels)
    XCTAssertNotEqual(pixels, original)
    for brightness in [0.0, 1.0] {
      try MidnightDimsum.dim(width: 1, height: 1, rgba: &pixels, brightness: brightness)
    }
  }
}
