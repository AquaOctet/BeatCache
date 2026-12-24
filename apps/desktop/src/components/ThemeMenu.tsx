import { chooseTheme, THEMES, useThemeChoice, type ThemeChoice } from "../lib/theme";

const GROUPS = [
  { scheme: "dark", label: "Dark themes" },
  { scheme: "light", label: "Light themes" },
] as const;

export default function ThemeMenu() {
  const choice = useThemeChoice();
  return (
    <label className="theme-menu">
      <span>Theme</span>
      <select value={choice} onChange={(e) => chooseTheme(e.target.value as ThemeChoice)}>
        <option value="system">System</option>
        {GROUPS.map(({ scheme, label }) => (
          <optgroup key={scheme} label={label}>
            {THEMES.filter((t) => t.scheme === scheme).map((t) => (
              <option key={t.id} value={t.id}>
                {t.name}
              </option>
            ))}
          </optgroup>
        ))}
      </select>
    </label>
  );
}
