import { t } from "./i18n";

type LongShotResultProps = {
  url: string;
  skippedFrames: number;
  onCopy: () => void;
  onSave: () => void;
  onCancel: () => void;
};

export function LongShotResult({
  url,
  skippedFrames,
  onCopy,
  onSave,
  onCancel,
}: LongShotResultProps) {
  return (
    <div className="stage long-shot">
      <img src={url} alt="" />
      <footer className="long-shot-footer">
        {skippedFrames > 0 && (
          <div className="long-shot-warning" role="status">
            {t("overlay.longshot.skipped", { frames: skippedFrames })}
          </div>
        )}
        <div className="toolbar">
          <button className="primary" onClick={onCopy} title={t("overlay.longshot.copy.title")}>
            {t("overlay.longshot.copy")}
          </button>
          <button onClick={onSave}>{t("overlay.longshot.save")}</button>
          <button onClick={onCancel}>{t("app.close")}</button>
        </div>
      </footer>
    </div>
  );
}
