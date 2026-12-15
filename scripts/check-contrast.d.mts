export interface ContrastCheckItem {
  theme: "light" | "dark";
  minimum: 3 | 4.5;
  name: string;
  worstRatio: number;
  bestRatio: number;
}

export interface ContrastReport {
  checks: ContrastCheckItem[];
  minRatio: number;
  passed: boolean;
}

export function themeVariables(cssText: string, theme: "light" | "dark"): (name: string) => string;
export function verifyDesignTokensContrast(cssText: string): ContrastReport;
