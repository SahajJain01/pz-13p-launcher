/// <reference types="vite/client" />

declare module "react-grab" {
  export function installReactDevTools(): void | Promise<void>;
}

declare module "react-scan" {
  export function installReactDevTools(): void | Promise<void>;
  export function scan(options?: { readonly enabled?: boolean }): void;
}
