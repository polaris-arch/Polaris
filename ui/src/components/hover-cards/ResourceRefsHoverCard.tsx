/** 桌面资源引用详情，引用列表由两端共用的规则资源逻辑提供。 */
import { useTranslation } from 'react-i18next';
import type { ResourceRef } from '@/domain/rule-resource-refs';
import { appPresetLabel } from './AppRuleHoverCard';

const REF_KIND_CLS: Record<ResourceRef['kind'], string> = {
  route: 'proto',
  dns: 'proto',
  app: 'aur',
  system: 'region',
};

/** 内容渲染：`refs` 由调用方保证非空（未引用态走既有 `.ref-badge.none` 的纯文本 `data-tip`，不挂本卡）。 */
export function ResourceRefsHoverCardContent({ refs }: { refs: ResourceRef[] }) {
  const { t } = useTranslation();
  return (
    <ul className="resource-ref-list" role="list">
      {refs.map((r, i) => (
        <li className="ref-line" key={i}>
          <span className={`pill ${REF_KIND_CLS[r.kind]}`}>
            {t(r.kind === 'dns' ? 'sidebar.dns' : `resources.refKind.${r.kind}`)}
          </span>
          <bdi>{r.kind === 'app' ? appPresetLabel(t, r.label, r.label, r.isCustom ?? false) : r.label}</bdi>
        </li>
      ))}
    </ul>
  );
}
