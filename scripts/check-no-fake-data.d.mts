export declare const FAKE_MARKERS: string[];
export declare const DEFAULT_DIRS: string[];
export declare function scanDirs(
  dirs: string[],
  markers?: string[]
): { missing: string[]; hits: { file: string; marker: string }[] };
