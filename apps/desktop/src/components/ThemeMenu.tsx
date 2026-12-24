import { chooseTheme, THEMES, useThemeChoice, type ThemeChoice } from "../lib/theme";

export default function ThemeMenu() {
  const choice = useThemeChoice();
  return (
    <label className="theme-menu">
      Theme
      <select value={choice} onChange={(e) => chooseTheme(e.target.value as ThemeChoice)}>
        <option value="system">System</option>
        {THEMES.map((t) => (
          <option key={t.id} value={t.id}>
            {t.name}
          </option>
        ))}
      </select>
    </label>
  );
}
