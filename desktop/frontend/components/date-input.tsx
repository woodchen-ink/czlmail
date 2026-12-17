"use client";

/**
 * Date and time fields written in the app's language instead of the native <input type="date|time">.
 *
 * The native fields follow the WebView's own language, not the one chosen in Settings: on an English Windows a
 * Czech UI showed 09/02/1970 and 12-hour times. These fields show the same numeric form as the rest of the app
 * (lib/date-text.ts), accept what people type in that form, and keep the native value format ("YYYY-MM-DD",
 * "HH:mm") so callers stay unchanged.
 */

import { useState } from "react";
import { CalendarDays, ChevronLeft, ChevronRight, ChevronsLeft, ChevronsRight } from "lucide-react";

import { useI18n } from "@/components/locale-provider";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { addMonths, getWeekdays, monthGrid, sameDay, startOfMonth, toDateInput } from "@/lib/date";
import { dateFromValue, dateInputHint, formatDateValue, parseDateText, parseTimeText } from "@/lib/date-text";
import { dateLocale, t } from "@/lib/i18n";
import { cn } from "@/lib/utils";

type FieldProps = Omit<React.ComponentProps<"input">, "value" | "onChange" | "type" | "defaultValue">;

interface DateInputProps extends FieldProps {
  /** "YYYY-MM-DD", "" or, with allowNoYear, "--MM-DD". */
  value: string;
  onChange: (value: string) => void;
  /** Contacts: a birthday may be typed without the year ("2.9."). */
  allowNoYear?: boolean;
}

export function DateInput({ value, onChange, allowNoYear, className, disabled, onBlur, onKeyDown, ...props }: DateInputProps) {
  useI18n();
  const locale = dateLocale();
  const [text, setText] = useState<string | null>(null);
  const [invalid, setInvalid] = useState(false);
  const [open, setOpen] = useState(false);
  const hint = dateInputHint(locale);

  function commit(raw: string): boolean {
    const parsed = parseDateText(raw, locale, { allowNoYear });
    if (parsed === null) {
      setInvalid(true);
      return false;
    }
    setInvalid(false);
    setText(null);
    if (parsed !== value) onChange(parsed);
    return true;
  }

  const selected = dateFromValue(value) ?? noYearDate(value);

  return (
    <div className={cn("relative w-full min-w-0", className)}>
      <Input
        {...props}
        disabled={disabled}
        value={text ?? formatDateValue(value, locale)}
        placeholder={hint}
        aria-invalid={invalid || undefined}
        title={invalid ? t("日期无效，请按 {0} 输入", hint) : props.title}
        className="pr-8 tabular-nums"
        onChange={(e) => {
          setText(e.target.value);
          setInvalid(false);
        }}
        onBlur={(e) => {
          if (text !== null) commit(text);
          onBlur?.(e);
        }}
        onKeyDown={(e) => {
          if (e.key === "Enter" && text !== null) {
            // Commit first; submitting the form in the same keystroke would read the old value.
            e.preventDefault();
            commit(text);
          } else if (e.key === "Escape" && text !== null) {
            e.stopPropagation();
            setText(null);
            setInvalid(false);
          } else if (e.key === "ArrowDown" && e.altKey) {
            e.preventDefault();
            setOpen(true);
          }
          onKeyDown?.(e);
        }}
      />
      <Popover open={open} onOpenChange={setOpen}>
        <PopoverTrigger asChild>
          <button
            type="button"
            disabled={disabled}
            aria-label={t("选择日期")}
            title={t("选择日期")}
            className="text-muted-foreground hover:text-foreground absolute top-1/2 right-1 flex size-6 -translate-y-1/2 items-center justify-center rounded-md disabled:opacity-50"
          >
            <CalendarDays className="size-4" />
          </button>
        </PopoverTrigger>
        <PopoverContent align="end" className="w-64 p-2">
          <DatePicker
            selected={selected}
            onSelect={(d) => {
              const next = toDateInput(d);
              setText(null);
              setInvalid(false);
              if (next !== value) onChange(next);
              setOpen(false);
            }}
            onClear={
              value
                ? () => {
                    setText(null);
                    setInvalid(false);
                    onChange("");
                    setOpen(false);
                  }
                : undefined
            }
          />
        </PopoverContent>
      </Popover>
    </div>
  );
}

/** "--09-02" shown on this year's calendar. */
function noYearDate(value: string): Date | null {
  const m = /^--(\d{2})-(\d{2})$/.exec(value);
  return m ? new Date(new Date().getFullYear(), +m[1] - 1, +m[2]) : null;
}

/** Month grid with month and year steps (a birthday may be decades back), Today and Clear. */
function DatePicker({ selected, onSelect, onClear }: { selected: Date | null; onSelect: (d: Date) => void; onClear?: () => void }) {
  const [month, setMonth] = useState(() => startOfMonth(selected ?? new Date()));
  const today = new Date();
  const title = new Intl.DateTimeFormat(dateLocale(), { year: "numeric", month: "long" }).format(month);

  return (
    <div className="flex flex-col gap-1 select-none">
      <div className="flex items-center justify-between">
        <div className="flex">
          <Button variant="ghost" size="icon" className="size-7" aria-label={t("上一年")} title={t("上一年")} onClick={() => setMonth(addMonths(month, -12))}>
            <ChevronsLeft className="size-4" />
          </Button>
          <Button variant="ghost" size="icon" className="size-7" aria-label={t("上个月")} title={t("上个月")} onClick={() => setMonth(addMonths(month, -1))}>
            <ChevronLeft className="size-4" />
          </Button>
        </div>
        <span className="text-sm font-medium">{title}</span>
        <div className="flex">
          <Button variant="ghost" size="icon" className="size-7" aria-label={t("下个月")} title={t("下个月")} onClick={() => setMonth(addMonths(month, 1))}>
            <ChevronRight className="size-4" />
          </Button>
          <Button variant="ghost" size="icon" className="size-7" aria-label={t("下一年")} title={t("下一年")} onClick={() => setMonth(addMonths(month, 12))}>
            <ChevronsRight className="size-4" />
          </Button>
        </div>
      </div>

      <div className="grid grid-cols-7 text-center">
        {getWeekdays().map((w) => (
          <span key={w} className="text-muted-foreground py-1 text-[11px]">
            {w}
          </span>
        ))}
        {monthGrid(month).map((d) => {
          const inMonth = d.getMonth() === month.getMonth();
          const isToday = sameDay(d, today);
          const isSelected = selected !== null && sameDay(d, selected);
          return (
            <button
              key={d.toISOString()}
              type="button"
              onClick={() => onSelect(d)}
              className={cn(
                "mx-auto flex size-7 items-center justify-center rounded-full text-xs tabular-nums transition-colors",
                "hover:bg-muted focus-visible:ring-ring focus-visible:ring-2 focus-visible:outline-none",
                !inMonth && "text-muted-foreground/60",
                isToday && !isSelected && "text-primary font-semibold",
                isSelected && "bg-primary text-primary-foreground hover:bg-primary font-medium",
              )}
            >
              {d.getDate()}
            </button>
          );
        })}
      </div>

      <div className="flex justify-between pt-1">
        <Button variant="ghost" size="sm" className="h-7" onClick={() => onSelect(today)}>
          {t("今天")}
        </Button>
        {onClear && (
          <Button variant="ghost" size="sm" className="h-7" onClick={onClear}>
            {t("清除")}
          </Button>
        )}
      </div>
    </div>
  );
}

interface TimeInputProps extends FieldProps {
  /** "HH:mm" or "". */
  value: string;
  onChange: (value: string) => void;
}

/** A 24-hour time field: accepts 9, 930, 9:30 or 9.30; arrow keys move by 15 minutes (with Shift by an hour). */
export function TimeInput({ value, onChange, className, onBlur, onKeyDown, ...props }: TimeInputProps) {
  useI18n();
  const [text, setText] = useState<string | null>(null);
  const [invalid, setInvalid] = useState(false);

  function commit(raw: string) {
    const parsed = parseTimeText(raw);
    if (parsed === null) {
      setInvalid(true);
      return;
    }
    setInvalid(false);
    setText(null);
    if (parsed !== value) onChange(parsed);
  }

  function step(minutes: number) {
    const current = parseTimeText(text ?? value) || "00:00";
    const [h, m] = current.split(":").map(Number);
    const total = (((h * 60 + m + minutes) % 1440) + 1440) % 1440;
    // Step from the current time onto the grid (9:10 + 15 -> 9:15), as Outlook does.
    const snapped = minutes > 0 ? Math.floor(total / Math.abs(minutes)) * Math.abs(minutes) : Math.ceil(total / Math.abs(minutes)) * Math.abs(minutes);
    const next = snapped % 1440;
    setText(null);
    setInvalid(false);
    onChange(`${String(Math.floor(next / 60)).padStart(2, "0")}:${String(next % 60).padStart(2, "0")}`);
  }

  return (
    <Input
      {...props}
      value={text ?? value}
      placeholder="00:00"
      inputMode="numeric"
      aria-invalid={invalid || undefined}
      title={invalid ? t("时间无效，例如 9:30 或 14:00") : props.title}
      className={cn("tabular-nums", className)}
      onChange={(e) => {
        setText(e.target.value);
        setInvalid(false);
      }}
      onBlur={(e) => {
        if (text !== null) commit(text);
        onBlur?.(e);
      }}
      onKeyDown={(e) => {
        if (e.key === "Enter" && text !== null) {
          e.preventDefault();
          commit(text);
        } else if (e.key === "Escape" && text !== null) {
          e.stopPropagation();
          setText(null);
          setInvalid(false);
        } else if (e.key === "ArrowUp" || e.key === "ArrowDown") {
          e.preventDefault();
          const size = e.shiftKey ? 60 : 15;
          step(e.key === "ArrowUp" ? size : -size);
        }
        onKeyDown?.(e);
      }}
    />
  );
}
