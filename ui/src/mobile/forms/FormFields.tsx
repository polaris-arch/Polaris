import { MobileActionReasonButton } from '../MobileActionReasonButton';
import { useTlsFingerprints } from '@/hooks/use-tls-fingerprints';
import { isSavedUtlsSelection, isUtlsField, nativeUtlsUnsupported, nodeUtlsOptions, tlsFingerprintStatus } from '@/domain/utls';
import { MobileInfo } from '../MobileInfo';
import { MobileSelect as MobileSelect } from '../MobileSelect';
/**
 * 移动端字段渲染器 —— `FieldSpec` 那张表在触屏上的呈现层。
 *
 * # 与桌面 `FieldSpec.tsx#FieldRenderer` 的分工
 *
 * **描述符共用，呈现层重写**（契约 A1：桌面渲染器的类名 `.fld` / `.input` / `.swt` 全落在
 * `components.css` = 桌面层叠链，import 进移动端会得到一堆没有样式的裸控件）。
 * 复用的那一半住在 `@/components/dialogs/field-spec`：类型、`parseNumberField`（R2 单点）、
 * `draftFromSpecs`。这里一条判据都不新造。
 *
 * # 三处**必须**与桌面不同（不是排版偏好）
 *
 *  1. 字段说明通过标签旁的信息按钮访问。点置灰控件查看原因，需要当场处理的安全警示仍完整显示。
 *  2. Select fields share the app-themed MobileSelect sheet. Disabled options remain visible;
 *     native select is retained only for standard form and change-event semantics.
 *  3. **`secret` 不做「◉/◎ 切换」那颗小按钮**，改成整行下方一颗有文字标签的按钮：44px 触控目标
 *     在一个 20px 的字形上不成立。
 *
 * # 渲染器与描述符的穷尽关系
 *
 * `switch (spec.t)` 以 `never` 兜底：`FieldSpec` 加一支而这里没补 case ⇒ **编译不过**。
 * 桌面那侧是 `if` 链 + 末尾兜底（text 档），加一支新类型会被静默渲染成文本框；这里不重复那个形态。
 */

import { useId, useState, type ReactElement } from 'react';
import {
  normalizeSelectOptions,
  parseNumberField,
  tlsEngineSelectOptions,
  type FieldSpec,
  type FormValue,
  type FormValues,
} from '@/components/dialogs/field-spec';

export interface MobileFieldProps {
  readonly spec: FieldSpec;
  readonly reality?: boolean;
  readonly tlsEngine?: unknown;
  readonly value: FormValue;
  readonly onChange: (value: FormValue) => void;
  /** 已本地化的字段取词器。 */
  readonly t: (key: string) => string;
}

/** Reviewed opt-ins only: format and risk stay in the authored summary. */
export const MOBILE_FIELD_HINT_SUMMARIES: Readonly<Record<string, string>> = {
  'node.field.certPinHint': 'mobileHelp.certPin',
  'node.field.noParrotHint': 'mobileHelp.noParrot',
  'node.field.spoofMethodHint': 'mobileHelp.spoofMethod',
  'node.field.tlsFragmentHint': 'mobileHelp.tlsFragment',
  'node.field.meshRoutesHint': 'mobileHelp.meshRoutes',
  'node.field.extraJsonHint': 'mobileHelp.extraJson',
  'node.field.masqueVersionHint': 'mobileHelp.masqueVersion',
  'node.field.tcServerPubHint': 'mobileHelp.tcServerPub',
  'node.field.tcPrivateKeyHint': 'mobileHelp.tcPrivateKey',
  'node.field.derpModeHint': 'mobileHelp.derpMode',
  'node.field.derpMapUrlHint': 'mobileHelp.derpMapUrl',
  'node.field.derpServersHint': 'mobileHelp.derpServers',
  'node.onDemandHint': 'mobileHelp.onDemand',
  'wg.detourHint': 'mobileHelp.wgDetour',
  'ts.detourHint': 'mobileHelp.tsDetour',
  'ts.listenPortHint': 'mobileHelp.tsListenPort',
  'ts.resolveByNameHint': 'mobileHelp.tsResolveByName',
};

const VISIBLE_FIELD_HINTS = new Set([
  'node.field.derpRegionHint',
  'node.field.h2HeadersHint',
  'node.field.h2HostHint',
  'node.field.insecureHint',
  'node.field.insecureCryptoHint',
  'node.field.masqueHeadersHint',
  'node.field.masquePathHint',
  'node.field.ovpnCaHint',
  'node.field.ovpnStaticCipherHint',
  'node.field.ovpnTlsExtraJsonHint',
  'node.field.secretKeysHint',
  'node.field.torArgsHint',
  'node.field.torrcHint',
  'node.field.zeroRttHint',
  'ts.sshHint',
]);

/** 一个字段。`switch` 以 `never` 兜底 —— 描述符加一支而这里没补 case ⇒ 编译不过。 */
export function MobileField({ spec, value, onChange, t, reality = false, tlsEngine }: MobileFieldProps): ReactElement | null {
  const fid = useId();
  const [secretVisible, setSecretVisible] = useState(false);
  const tlsFingerprints = useTlsFingerprints(isUtlsField(spec.k));
  const label = t(spec.label);
  const disabled = spec.t === 'switch' && spec.disabled === true;
  const hint = spec.t === 'switch' && disabled ? spec.disabledHint ?? spec.hint : spec.hint;
  const explanation = hint === undefined ? '' : t(hint);
  const visible = hint !== undefined && VISIBLE_FIELD_HINTS.has(hint);
  const summary = hint === undefined ? undefined : MOBILE_FIELD_HINT_SUMMARIES[hint];
  const labelEl = spec.t === 'switch' ? (
    <span className="m-form-label" id={fid}>{label}</span>
  ) : (
    <label className="m-form-label" htmlFor={fid}>
      {label}
      {spec.opt === true && <span className="m-form-opt">{t('common.optional')}</span>}
    </label>
  );
  const labelDetails = spec.t === 'select' && isUtlsField(spec.k)
    ? t('node.utls.description')
    : !disabled && !visible && summary === undefined ? explanation : '';
  const fieldLabel = labelDetails === '' ? labelEl : (
    <MobileInfo title={label} summary={labelEl} details={labelDetails} />
  );
  const fieldHint = !disabled && explanation !== '' && (visible ? <p className="m-form-hint">{explanation}</p> : summary !== undefined && (
    <div className="m-form-hint"><MobileInfo title={label} summary={t(summary)} details={explanation} /></div>
  ));

  switch (spec.t) {
    case 'switch': {
      const on = value === true;
      return (
        <div className="m-form-row m-form-switch">
          <div className="m-form-switch-tx">
            {fieldLabel}
            {fieldHint}
          </div>
          <MobileActionReasonButton
            label={label}
            role="switch"
            aria-checked={on}
            aria-labelledby={fid}
            className={`m-form-swt${on ? ' on' : ''}`}
            reason={disabled ? explanation : undefined}
            disabled={disabled && !explanation}
            onClick={() => onChange(!on)}
          />
        </div>
      );
    }
    case 'select': {
      const engineOptions = spec.k === 'engine' ? tlsEngineSelectOptions(spec.options, value) : undefined;
      if (engineOptions?.length === 1) return null;
      const unavailableEngine = engineOptions?.some(([optionValue, , disabled]) => optionValue === value && disabled);
      const options = normalizeSelectOptions(engineOptions ?? (isUtlsField(spec.k)
        ? nodeUtlsOptions(spec.k === 'stlsFp', tlsFingerprints, reality, typeof value === 'string' ? value : undefined, tlsEngine)
        : spec.options), value, t);
      return (
        <div className="m-form-row">
          {fieldLabel}
          <MobileSelect
            id={fid}
            className="m-form-select"
            value={typeof value === 'string' ? value : ''}
            aria-describedby={unavailableEngine ? `${fid}-reason` : undefined}
            onChange={(e) => onChange(e.target.value)}
          >
            {options.map((o) => (
              <option key={o.value} value={o.value} disabled={o.disabled === true} data-online={o.online} data-capability={o.capability}>
                {o.label}
              </option>
            ))}
          </MobileSelect>
          {unavailableEngine && <p className="m-form-hint" id={`${fid}-reason`}>{t('node.field.tlsEngineSavedUnavailable')}</p>}
          {spec.k === 'fp' && nativeUtlsUnsupported(tlsEngine, tlsFingerprints, reality) && <p className="m-form-hint">{t('node.utls.engineUnsupported')}</p>}
          {isUtlsField(spec.k) && isSavedUtlsSelection(value) && <p className="m-form-hint">{t('node.utls.savedHint')}</p>}
          {isUtlsField(spec.k) && <p className="m-form-hint" role="status">{tlsFingerprintStatus(tlsFingerprints, t)}</p>}
          {reality && <p className="m-form-hint">{t('node.utls.realityRequired')}</p>}
          {fieldHint}
        </div>
      );
    }
    case 'number':
      return (
        <div className="m-form-row">
          {fieldLabel}
          <input
            id={fid}
            className={`m-form-input${spec.mono === true ? ' mono' : ''}`}
            inputMode="numeric"
            value={value === undefined || value === null ? '' : String(value)}
            placeholder={spec.ph ?? '—'}
            /* R2 单点：空串 → undefined（允许退格删空重录），**绝不硬塞 0**。 */
            onChange={(e) => onChange(parseNumberField(e.target.value))}
          />
          {fieldHint}
        </div>
      );
    case 'textarea':
      return (
        <div className="m-form-row">
          {fieldLabel}
          <textarea
            id={fid}
            className={`m-form-input m-form-area${spec.mono === true ? ' mono' : ''}${
              spec.secret === true && !secretVisible ? ' masked' : ''
            }`}
            rows={spec.rows ?? 4}
            value={typeof value === 'string' ? value : ''}
            placeholder={spec.ph}
            onChange={(e) => onChange(e.target.value)}
          />
          {spec.secret === true && (
            <button
              type="button"
              className="m-form-reveal"
              aria-pressed={secretVisible}
              onClick={() => setSecretVisible((v) => !v)}
            >
              {secretVisible ? t('common.hideSecret') : t('common.showSecret')}
            </button>
          )}
          {fieldHint}
        </div>
      );
    case 'text':
      return (
        <div className="m-form-row">
          {fieldLabel}
          <input
            id={fid}
            type={spec.secret === true && !secretVisible ? 'password' : 'text'}
            className={`m-form-input${spec.mono === true ? ' mono' : ''}`}
            value={typeof value === 'string' ? value : ''}
            placeholder={spec.ph ?? '—'}
            onChange={(e) => onChange(e.target.value)}
          />
          {spec.secret === true && (
            <button
              type="button"
              className="m-form-reveal"
              aria-pressed={secretVisible}
              onClick={() => setSecretVisible((v) => !v)}
            >
              {secretVisible ? t('common.hideSecret') : t('common.showSecret')}
            </button>
          )}
          {fieldHint}
        </div>
      );
    default: {
      /* 穷尽兜底。`FieldSpec` 加一支而这里没补 case ⇒ 这一行编译不过（见文件头注）。 */
      const never: never = spec;
      throw new Error(`unhandled FieldSpec kind: ${JSON.stringify(never)}`);
    }
  }
}

export interface MobileFieldsProps {
  readonly fields: readonly FieldSpec[];
  readonly values: FormValues;
  readonly onChange: (key: string, value: FormValue) => void;
  readonly t: (key: string) => string;
}

/** 一组字段。显隐谓词（`when`）只在这一处执行，与桌面 `FormFields` 同一条。 */
export function MobileFields({ fields, values, onChange, t }: MobileFieldsProps): ReactElement {
  return (
    <>
      {fields
        .filter((f) => f.k !== 'reverseMesh' && (!f.when || f.when(values)))
        .map((f) => (
          <MobileField
            key={f.k}
            spec={f}
            reality={f.k === 'fp' && values.sec === 'reality'}
            tlsEngine={values.engine}
            value={values[f.k]}
            onChange={(v) => onChange(f.k, v)}
            t={t}
          />
        ))}
    </>
  );
}
