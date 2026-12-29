import CMidnightDimsum

public enum MidnightDimsum {
  public enum DimError: Error {
    case invalidInput
    case processingFailed
  }

  public static func dim(
    width: Int, height: Int, rgba: inout [UInt8],
    background: UInt32 = 0x000000, text: UInt32 = 0xe7e9ea,
    brightness: Double = 0.6, redFilter: Bool = false
  ) throws {
    guard let w = UInt32(exactly: width), let h = UInt32(exactly: height),
      w > 0, h > 0, rgba.count.isMultiple(of: 4),
      UInt64(w) * UInt64(h) == UInt64(rgba.count / 4),
      background <= 0xffffff, text <= 0xffffff, (0...1).contains(brightness)
    else { throw DimError.invalidInput }

    let success = rgba.withUnsafeMutableBufferPointer { pixels in
      midnight_dimsum_dim(
        w, h, pixels.baseAddress, pixels.count, background, text, brightness, redFilter)
    }
    guard success else { throw DimError.processingFailed }
  }
}
