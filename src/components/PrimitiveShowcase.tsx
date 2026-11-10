import { useEffect, useState } from "react";
import { ActionButton } from "./ActionButton";

export interface ReactDevToolsAdapter {
  readonly install: () => void | Promise<void>;
  readonly name: "react-grab" | "react-scan";
}

type DevelopmentToolsProps = {
  readonly adapters?: readonly ReactDevToolsAdapter[];
};

const NO_DEV_TOOL_ADAPTERS: readonly ReactDevToolsAdapter[] = [];
const OPTIONAL_DEV_TOOL_NAMES = ["react-grab", "react-scan"] as const;
type OptionalDevToolName = (typeof OPTIONAL_DEV_TOOL_NAMES)[number];
type ScanOptions = { readonly enabled: boolean };
type DevToolInstaller = () => void | Promise<void>;
type OptionalDevToolModule = {
  readonly default?: unknown;
  readonly installReactDevTools?: unknown;
  readonly scan?: unknown;
};

function asModule(value: unknown): OptionalDevToolModule | null {
  return typeof value === "object" && value !== null ? value : null;
}

function readExport(value: unknown, name: "installReactDevTools" | "scan"): unknown {
  const module = asModule(value);
  if (!module) return undefined;
  const direct = name === "installReactDevTools" ? module.installReactDevTools : module.scan;
  if (direct !== undefined) return direct;
  const defaultModule = asModule(module.default);
  return name === "installReactDevTools" ? defaultModule?.installReactDevTools : defaultModule?.scan;
}

function isInstaller(value: unknown): value is DevToolInstaller {
  return typeof value === "function";
}

function isScan(value: unknown): value is (options: ScanOptions) => void {
  return typeof value === "function";
}

function readInstaller(value: unknown): DevToolInstaller | null {
  const candidate = readExport(value, "installReactDevTools");
  return isInstaller(candidate) ? candidate : null;
}

function readScan(value: unknown): ((options: ScanOptions) => void) | null {
  const candidate = readExport(value, "scan");
  return isScan(candidate) ? candidate : null;
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

// Adapters install once per page: the Settings panel remounts this component on every open,
// and StrictMode replays effects (FE-12). Keyed by adapter object, so the cached optional
// adapters and any explicit prop are each installed at most once.
const installedAdapters = new WeakSet<ReactDevToolsAdapter>();

function installAdapter(adapter: ReactDevToolsAdapter): void {
  if (installedAdapters.has(adapter)) return;
  installedAdapters.add(adapter);
  try {
    void Promise.resolve(adapter.install()).catch(error => {
      console.debug("Optional React dev tool adapter failed: " + adapter.name + " (" + errorMessage(error) + ")");
    });
  } catch (error) {
    console.debug("Optional React dev tool adapter failed: " + adapter.name + " (" + errorMessage(error) + ")");
  }
}

function createGrabInstaller(value: unknown): DevToolInstaller {
  return readInstaller(value) ?? (() => undefined);
}

function createScanInstaller(value: unknown): DevToolInstaller {
  const scan = readScan(value);
  if (scan) return () => scan({ enabled: true });
  return readInstaller(value) ?? (() => undefined);
}

const OPTIONAL_DEV_TOOL_ADAPTERS: Record<OptionalDevToolName, (value: unknown) => DevToolInstaller> = {
  "react-grab": createGrabInstaller,
  "react-scan": createScanInstaller,
};

async function importOptionalDevTool(name: OptionalDevToolName): Promise<unknown> {
  try {
    return await import(/* @vite-ignore */ name);
  } catch (error) {
    const reason = error instanceof Error ? error.message : String(error);
    console.debug("Optional React dev tool unavailable: " + name + " (" + reason + ")");
    return null;
  }
}

let optionalDevToolsPromise: Promise<readonly ReactDevToolsAdapter[]> | undefined;

function loadOptionalDevTools(): Promise<readonly ReactDevToolsAdapter[]> {
  if (!optionalDevToolsPromise) {
    optionalDevToolsPromise = Promise.all(OPTIONAL_DEV_TOOL_NAMES.map(async name => {
      const module = await importOptionalDevTool(name);
      if (module === null) return null;
      return { name, install: OPTIONAL_DEV_TOOL_ADAPTERS[name](module) };
    })).then(adapters => adapters.filter(
      (adapter): adapter is ReactDevToolsAdapter => adapter !== null,
    ));
  }
  return optionalDevToolsPromise;
}

export function DevelopmentTools({ adapters = NO_DEV_TOOL_ADAPTERS }: DevelopmentToolsProps) {
  const [optionalAdapters, setOptionalAdapters] = useState<readonly ReactDevToolsAdapter[]>(NO_DEV_TOOL_ADAPTERS);

  useEffect(() => {
    let disposed = false;
    void loadOptionalDevTools().then(loadedAdapters => {
      if (!disposed) setOptionalAdapters(loadedAdapters);
    });
    return () => {
      disposed = true;
    };
  }, []);

  useEffect(() => {
    for (const adapter of [...adapters, ...optionalAdapters]) installAdapter(adapter);
  }, [adapters, optionalAdapters]);

  return (
    <details className="primitive-showcase">
      <summary>Primitive showcase</summary>
      <div className="settings-actions" aria-label="Development button states">
        <ActionButton variant="primary" size="main">Primary main</ActionButton>
        <ActionButton>Secondary compact</ActionButton>
        <ActionButton variant="danger">Danger compact</ActionButton>
        <ActionButton busy>Busy…</ActionButton>
        <ActionButton disabled>Disabled</ActionButton>
      </div>
    </details>
  );
}
