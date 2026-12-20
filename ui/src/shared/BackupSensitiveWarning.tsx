import { useTranslation } from 'react-i18next';
import './backup-sensitive-warning.css';

/** Unencrypted-credential warning; callers show it only for sensitive selections. */
export function BackupSensitiveWarning() {
  const { t } = useTranslation();
  return (
    <div className="backup-sensitive-warning" data-backup-sensitive-warning="">
      <svg aria-hidden="true" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8}>
        <circle cx="12" cy="12" r="9" />
        <path d="M12 8v5M12 16h.01" />
      </svg>
      <span>{t('settings.backup.sensitiveExportHint')}</span>
    </div>
  );
}
