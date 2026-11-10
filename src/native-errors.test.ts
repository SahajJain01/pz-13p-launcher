import { describe, expect, it } from "vitest";
import fixture from "../src-tauri/tests/fixtures/error-codes.json";
import { NATIVE_ERROR_CODES, nativeError, parseNativeError } from "./native-errors";

describe("native error contract", () => {
  it("lists exactly the codes of the shared fixture, in order (asserted by Rust too)", () => {
    expect([...NATIVE_ERROR_CODES]).toStrictEqual(fixture);
    expect(new Set(NATIVE_ERROR_CODES).size).toBe(NATIVE_ERROR_CODES.length);
  });

  it("parses every code and strips the prefix for display", () => {
    for (const code of NATIVE_ERROR_CODES) {
      expect(parseNativeError("[" + code + "] Something happened")).toStrictEqual({ code, message: "Something happened" });
      expect(parseNativeError(new Error(nativeError(code, "x")))).toStrictEqual({ code, message: "x" });
    }
  });

  it("keeps uncoded and unknown-coded errors displayable without a code", () => {
    expect(parseNativeError("plain failure")).toStrictEqual({ code: null, message: "plain failure" });
    expect(parseNativeError("[E_FUTURE_CODE] newer native")).toStrictEqual({ code: null, message: "newer native" });
    expect(parseNativeError("[not a code] text")).toStrictEqual({ code: null, message: "[not a code] text" });
    expect(parseNativeError(undefined)).toStrictEqual({ code: null, message: "undefined" });
  });
});
