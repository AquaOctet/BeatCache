// The owner's ÷2 / ×2 choices of this session. They are kept by sample and laid
// over whatever row is shown, so every copy of a row has them at once, and a
// page or ranking loaded before the change cannot bring the old tempo back.

import { useCallback, useRef, useState } from "react";
import { api, type SampleRow, type Tempo } from "./api";

/** A chosen BPM; null for the automatic tempo. */
type Choice = number | null;

function chosenTempo({ tempo, isLoop }: SampleRow, choice: Choice): Tempo | null {
  // Two names of the same audio can have two automatic tempos.
  const { auto, autoSource } = tempo ?? { auto: null, autoSource: null };
  if (choice !== null) return isLoop ? { bpm: choice, source: "you", auto, autoSource } : null;
  return auto === null || autoSource === null ? null : { bpm: auto, source: autoSource, auto, autoSource };
}

export function useTempoChoices(onError: (message: string) => void, onSaved: () => void) {
  const [shown, setShown] = useState<ReadonlyMap<number, Choice>>(new Map());
  const wanted = useRef(new Map<number, Choice>());
  const saved = useRef(new Map<number, Choice>());
  const saving = useRef(new Set<number>());
  /** To be forgotten when their save ends. */
  const leaving = useRef(new Set<number>());

  const drop = useCallback((sampleId: number) => {
    wanted.current.delete(sampleId);
    saved.current.delete(sampleId);
  }, []);

  /** One call per sample at a time, so that a slow one cannot overtake the
   * last choice; choices replaced meanwhile are never sent. */
  const choose = useCallback(
    async (sampleId: number, choice: Choice) => {
      leaving.current.delete(sampleId);
      wanted.current.set(sampleId, choice);
      setShown(new Map(wanted.current));
      if (saving.current.has(sampleId)) return;
      saving.current.add(sampleId);
      for (;;) {
        const next = wanted.current.get(sampleId) ?? null;
        try {
          await api.correctBpm(sampleId, next);
          saved.current.set(sampleId, next);
          onSaved();
        } catch (e) {
          onError(`Tempo not saved: ${String(e)}`);
          if (wanted.current.get(sampleId) === next) {
            const before = saved.current.get(sampleId);
            if (before === undefined) wanted.current.delete(sampleId);
            else wanted.current.set(sampleId, before);
            setShown(new Map(wanted.current));
            break;
          }
        }
        if (wanted.current.get(sampleId) === next) break;
      }
      saving.current.delete(sampleId);
      if (leaving.current.delete(sampleId)) {
        drop(sampleId);
        setShown(new Map(wanted.current));
      }
    },
    [onError, onSaved, drop],
  );

  const withChoice = useCallback(
    <T extends SampleRow | null>(row: T): T => {
      const choice = row ? shown.get(row.sampleId) : undefined;
      return row && choice !== undefined ? { ...row, tempo: chosenTempo(row, choice) } : row;
    },
    [shown],
  );

  /** For when samples were deleted: new ones can get their ids. */
  const forget = useCallback(() => {
    for (const id of [...wanted.current.keys()]) {
      if (saving.current.has(id)) leaving.current.add(id);
      else drop(id);
    }
    setShown(new Map(wanted.current));
  }, [drop]);

  return { choices: shown, choose, withChoice, forget };
}
