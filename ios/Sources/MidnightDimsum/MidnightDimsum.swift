import CMidnightDimsum
import Foundation

public enum Dimsum {
  public enum Failure: Error {
    case invalidColor, invalidBrightness, invalidDimensions, invalidBuffer
    case readError, imageTooLarge, unsupportedFormat, decodeError, encodeError, processingFailed
  }

  public struct Options {
    public var background: Int
    public var text: Int
    public var brightness: Double
    public var redFilter: Bool

    public init(
      background: Int = 0, text: Int = 0xe7e9ea, brightness: Double = 0.6, redFilter: Bool = false
    ) {
      self.background = background
      self.text = text
      self.brightness = brightness
      self.redFilter = redFilter
    }

    fileprivate var error: Failure? {
      guard (0...0xffffff).contains(background), (0...0xffffff).contains(text) else {
        return .invalidColor
      }
      return (0...1).contains(brightness) ? nil : .invalidBrightness
    }

    fileprivate var native: DimsumOptions {
      DimsumOptions(
        background: UInt32(background), text: UInt32(text), brightness: brightness,
        redFilter: redFilter)
    }
  }

  public struct Info: Equatable {
    public let gain, textZone, lightShare, level: Double?
  }

  public struct ProcessedImage {
    public let data: [UInt8]
    public let width, height: Int
    public let info: Info
  }

  private static let maxBytes = 16 * 1024 * 1024

  public static func image(_ input: Data, options: Options = Options()) -> Result<Data, Failure> {
    if let error = options.error { return .failure(error) }
    guard input.count <= maxBytes else { return .failure(.imageTooLarge) }
    let output = input.withUnsafeBytes { bytes in
      midnight_dimsum_image(
        bytes.bindMemory(to: UInt8.self).baseAddress, bytes.count, options.native)
    }
    guard let data = output.data else {
      switch output.error {
      case 1: return .failure(.unsupportedFormat)
      case 2: return .failure(.decodeError)
      case 3: return .failure(.encodeError)
      case 4: return .failure(.imageTooLarge)
      default: return .failure(.processingFailed)
      }
    }
    defer { midnight_dimsum_free(output) }
    return .success(Data(bytes: data, count: output.len))
  }

  public static func image(_ file: URL, options: Options = Options()) -> Result<Data, Failure> {
    if let error = options.error { return .failure(error) }
    guard file.isFileURL, let stream = InputStream(url: file) else { return .failure(.readError) }
    return image(stream, options: options)
  }

  public static func image(_ stream: InputStream, options: Options = Options()) -> Result<
    Data, Failure
  > {
    if let error = options.error { return .failure(error) }
    let ownsStream = stream.streamStatus == .notOpen
    if ownsStream { stream.open() }
    defer { if ownsStream { stream.close() } }
    var input = Data()
    var buffer = [UInt8](repeating: 0, count: 64 * 1024)
    while input.count <= maxBytes {
      let limit = min(buffer.count, maxBytes + 1 - input.count)
      let count = stream.read(&buffer, maxLength: limit)
      if count < 0 { return .failure(.readError) }
      if count == 0 { return image(input, options: options) }
      input.append(buffer, count: count)
    }
    return .failure(.imageTooLarge)
  }

  public static func pixels(
    _ data: [UInt8], width: Int, height: Int, options: Options = Options()
  ) -> Result<ProcessedImage, Failure> {
    var copy = data
    return pixels(inPlace: &copy, width: width, height: height, options: options)
  }

  public static func pixels(
    inPlace data: inout [UInt8], width: Int, height: Int, options: Options = Options()
  ) -> Result<ProcessedImage, Failure> {
    if let error = options.error { return .failure(error) }
    guard let w = UInt32(exactly: width), let h = UInt32(exactly: height),
      w > 0, h > 0, width <= Int.max / 4 / height
    else { return .failure(.invalidDimensions) }
    guard data.count == width * height * 4 else { return .failure(.invalidBuffer) }
    var values = DimsumInfo()
    let success = data.withUnsafeMutableBufferPointer { bytes in
      midnight_dimsum_pixels(bytes.baseAddress, bytes.count, w, h, options.native, &values)
    }
    guard success else { return .failure(.processingFailed) }
    func value(_ x: Double) -> Double? { x.isNaN ? nil : x }
    let info = Info(
      gain: value(values.gain), textZone: value(values.textZone),
      lightShare: value(values.lightShare), level: value(values.level))
    return .success(ProcessedImage(data: data, width: width, height: height, info: info))
  }
}
