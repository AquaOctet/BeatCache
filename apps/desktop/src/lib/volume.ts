// The preview volume and the scale of the level meter.

export interface Volume {
  /** Where the slider is, 0 to 100. */
  level: number;
  muted: boolean;
}

export const parseVolume = (stored: string | null): Volume => {
  const [level, muted] = (stored ?? "").split(" ");
  const number = level === "" ? NaN : Number(level);
  return { level: Number.isFinite(number) ? Math.min(100, Math.max(0, Math.round(number))) : 100, muted: muted === "muted" };
};

export const volumeText = ({ level, muted }: Volume) => (muted ? `${level} muted` : String(level));

/** What the player multiplies by. Squared, because half as loud to the ear is
 * far less than half the signal. */
export const gainOf = ({ level, muted }: Volume) => (muted ? 0 : (level / 100) ** 2);

/** The quietest level the meter shows, in dB. */
export const FLOOR_DB = -48;

export const toDb = (peak: number) => (peak > 0 ? 20 * Math.log10(peak) : -Infinity);

/** How far the meter reaches, 0 to 1. */
export const reach = (peak: number) => Math.min(1, Math.max(0, 1 - toDb(peak) / FLOOR_DB));
