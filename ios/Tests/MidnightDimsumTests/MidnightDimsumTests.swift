import MidnightDimsum
import XCTest

final class MidnightDimsumTests: XCTestCase {
  func testRustParity() throws {
    guard let directory = ProcessInfo.processInfo.environment["DIMSUM_REFERENCE"] else {
      throw XCTSkip("Run make ios-test to generate Rust reference images")
    }
    func file(_ name: String) -> URL { URL(fileURLWithPath: "\(directory)/\(name)") }
    let custom = Dimsum.Options(
      background: 0x13141b, text: 0xb8bec7, brightness: 0.8, redFilter: true)
    let input = try Data(contentsOf: file("input.rgba"))
    let original = Array(input)
    for (name, options) in [("default", Dimsum.Options()), ("custom", custom)] {
      let output = try Dimsum.pixels(original, width: 200, height: 120, options: options).get()
      XCTAssertEqual(output.width, 200)
      XCTAssertEqual(output.height, 120)
      XCTAssertEqual(Data(original), input)
      XCTAssertEqual(Data(output.data), try Data(contentsOf: file("\(name).rgba")))
      let info = output.info
      let values = [info.gain, info.textZone, info.lightShare, info.level].map { $0 ?? .nan }
      XCTAssertEqual(
        values.withUnsafeBytes { Data($0) }, try Data(contentsOf: file("\(name).info")))
      var pixels = original
      let updated = try Dimsum.pixels(inPlace: &pixels, width: 200, height: 120, options: options)
        .get()
      XCTAssertTrue(pixels == output.data)
      XCTAssertEqual(updated.info, info)
    }
    let expected = try Data(contentsOf: file("custom.png"))
    let url = file("input.png")
    XCTAssertEqual(try Dimsum.image(url, options: custom).get(), expected)
    XCTAssertEqual(try Dimsum.image(Data(contentsOf: url), options: custom).get(), expected)
  }

  func testStreamsAndErrors() throws {
    let webp = try XCTUnwrap(
      Data(
        base64Encoded:
          "UklGRjgAAABXRUJQVlA4TCwAAAAvx8AdAA8w//M///MfeFDaSAqEo/+O6GwtP45E9F9AUGiCF6j4GBUd6BV9BA=="
      ))
    let stream = InputStream(data: webp)
    stream.open()
    defer { stream.close() }
    let png = try Dimsum.image(stream).get()
    XCTAssertNotEqual(stream.streamStatus, .closed)
    XCTAssertEqual(png.prefix(8), Data([137, 80, 78, 71, 13, 10, 26, 10]))
    XCTAssertEqual(Dimsum.image(webp), .success(png))
    XCTAssertEqual(Dimsum.image(Data()), .failure(.unsupportedFormat))
    XCTAssertEqual(Dimsum.image(png.prefix(8)), .failure(.decodeError))
    XCTAssertEqual(Dimsum.image(webp, options: .init(background: -1)), .failure(.invalidColor))
    XCTAssertEqual(Dimsum.image(URL(fileURLWithPath: "/missing-\(UUID())")), .failure(.readError))
    let large = InputStream(data: Data(count: 16 * 1024 * 1024 + 1))
    XCTAssertEqual(Dimsum.image(large), .failure(.imageTooLarge))
    XCTAssertEqual(large.streamStatus, .closed)
  }

  func testInvalidInputPreservesPixels() throws {
    let original: [UInt8] = [255, 255, 255, 255]
    var pixels = original
    func check(_ failure: Dimsum.Failure, _ w: Int, _ h: Int, _ options: Dimsum.Options = .init()) {
      let result = Dimsum.pixels(inPlace: &pixels, width: w, height: h, options: options)
      XCTAssertThrowsError(try result.get()) { XCTAssertEqual($0 as? Dimsum.Failure, failure) }
      XCTAssertEqual(pixels, original)
    }
    for (w, h) in [(0, 1), (-1, 1), (Int.max, 1), (0xffff_ffff, 0xffff_ffff)] {
      check(.invalidDimensions, w, h)
    }
    check(.invalidBuffer, 1, 2)
    for brightness in [Double.nan, .infinity, -0.1, 1.1] {
      check(.invalidBrightness, 1, 1, .init(brightness: brightness))
    }
    check(.invalidColor, 1, 1, .init(text: 0xff00_0000))
    _ = try Dimsum.pixels(inPlace: &pixels, width: 1, height: 1).get()
    XCTAssertNotEqual(pixels, original)
    for brightness in [0.0, 1.0] {
      _ = try Dimsum.pixels(original, width: 1, height: 1, options: .init(brightness: brightness))
        .get()
    }
  }
}
