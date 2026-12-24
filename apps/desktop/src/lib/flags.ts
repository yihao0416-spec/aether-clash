// Pure country / region detection and display cleanup for proxy node names.
// No runes, no DOM, no imports — safe to import anywhere or test in Node.

const VALID_CODES = new Set([
  'HK', 'TW', 'JP', 'SG', 'US', 'KR', 'GB', 'DE', 'FR', 'CA', 'AU', 'NL', 'RU',
  'CN', 'IN', 'TR', 'MY', 'TH', 'VN', 'PH', 'ID', 'BR', 'CH', 'SE', 'FI', 'IT',
  'ES', 'PL', 'UA', 'MO', 'AR', 'AE', 'IE', 'NO', 'DK', 'AT', 'BE', 'MX', 'NZ',
]);

/** Keyword rules ordered from most specific to broader aliases. */
const KEYWORD_RULES: [string, RegExp][] = [
  ['HK', /香港|港线|hong\s*kong/i],
  ['TW', /台湾|台灣|台北|高雄|台中|taiwan|taipei/i],
  ['MO', /澳门|澳門|macau|macao/i],
  ['JP', /日本|东京|東京|大阪|名古屋|福冈|北海道|japan|tokyo|osaka/i],
  ['SG', /新加坡|狮城|singapore/i],
  ['US', /美国|美國|洛杉矶|硅谷|圣何塞|纽约|西雅图|芝加哥|达拉斯|凤凰城|波特兰|usa|united\s*states|los\s*angeles|san\s*jose|silicon\s*valley|new\s*york|seattle/i],
  ['KR', /韩国|韓國|首尔|釜山|korea|seoul/i],
  ['GB', /英国|英國|伦敦|曼彻斯特|united\s*kingdom|britain|london|england/i],
  ['DE', /德国|德國|法兰克福|柏林|germany|frankfurt|berlin/i],
  ['FR', /法国|法國|巴黎|马赛|france|paris/i],
  ['CA', /加拿大|多伦多|温哥华|canada|toronto|vancouver/i],
  ['AU', /澳大利亚|澳洲|悉尼|墨尔本|australia|sydney|melbourne/i],
  ['NL', /荷兰|荷蘭|阿姆斯特丹|netherlands|amsterdam/i],
  ['RU', /俄罗斯|俄羅斯|莫斯科|圣彼得堡|russia|moscow/i],
  ['IN', /印度|孟买|班加罗尔|india|mumbai|bangalore/i],
  ['TR', /土耳其|伊斯坦布尔|turkey|istanbul|türkiye/i],
  ['MY', /马来西亚|馬來西亞|吉隆坡|malaysia|kuala\s*lumpur/i],
  ['TH', /泰国|泰國|曼谷|thailand|bangkok/i],
  ['VN', /越南|胡志明|河内|vietnam|hanoi/i],
  ['PH', /菲律宾|菲律賓|马尼拉|philippines|manila/i],
  ['ID', /印度尼西亚|印尼|雅加达|indonesia|jakarta/i],
  ['BR', /巴西|圣保罗|brazil|sao\s*paulo/i],
  ['CH', /瑞士|苏黎世|日内瓦|switzerland|zurich|geneva/i],
  ['SE', /瑞典|斯德哥尔摩|sweden|stockholm/i],
  ['FI', /芬兰|芬蘭|赫尔辛基|finland|helsinki/i],
  ['IT', /意大利|米兰|罗马|italy|milan|rome/i],
  ['ES', /西班牙|马德里|spain|madrid/i],
  ['PL', /波兰|华沙|poland|warsaw/i],
  ['UA', /乌克兰|基辅|ukraine|kyiv/i],
  ['CN', /中国|中國|回国|上海|北京|广州|深圳|china|beijing|shanghai/i],
  ['AR', /阿根廷|布宜诺斯艾利斯|argentina/i],
  ['AE', /阿联酋|迪拜|阿布扎比|uae|dubai|emirates/i],
  ['IE', /爱尔兰|都柏林|ireland|dublin/i],
  ['NO', /挪威|奥斯陆|norway|oslo/i],
  ['DK', /丹麦|哥本哈根|denmark|copenhagen/i],
  ['AT', /奥地利|维也纳|austria|vienna/i],
  ['BE', /比利时|布鲁塞尔|belgium|brussels/i],
  ['MX', /墨西哥|mexico/i],
  ['NZ', /新西兰|奥克兰|new\s*zealand|auckland/i],
];

/** Traffic/expiry/announcement pseudo-nodes must never show a country flag. */
const INFO_NODE_RE = /剩余流量|套餐到期|到期时间|距离下次重置|重置剩余|官网|网址|更新订阅|过期时间|流量重置|已用流量|有效时间|订阅更新|客服|公告|群组|频道/i;

/** Regional Indicator emoji pair (e.g. `🇭🇰` → `HK`). */
const FLAG_EMOJI_RE = /[\u{1F1E6}-\u{1F1FF}]{2}/u;
const LEADING_FLAG_EMOJI_RE = /^(?:[\u{1F1E6}-\u{1F1FF}]{2}\s*)+/u;

/** Normalize a two-letter ISO code (`UK` → `GB`). */
function normalizeCode(raw: string): string | null {
  const upper = raw.toUpperCase();
  if (upper === 'UK') return 'GB';
  return VALID_CODES.has(upper) ? upper : null;
}

/** Decode a Regional Indicator pair into a 2-letter ASCII country code. */
function decodeFlagEmoji(pair: string): string | null {
  const chars = Array.from(pair);
  if (chars.length < 2) return null;
  const a = chars[0].codePointAt(0);
  const b = chars[1].codePointAt(0);
  if (a === undefined || b === undefined) return null;
  if (a < 0x1f1e6 || a > 0x1f1ff || b < 0x1f1e6 || b > 0x1f1ff) return null;
  const code = String.fromCharCode(a - 0x1f1e6 + 65, b - 0x1f1e6 + 65);
  return normalizeCode(code);
}

/**
 * Detect a 2-letter ISO country / region code from an egress code, flag emoji,
 * or proxy node name (e.g. `HK`, `🇭🇰 香港01`, `日本高速02`, `US-LA-01`).
 */
export function detectCountryCode(text: string | null | undefined): string | null {
  if (!text) return null;
  const trimmed = text.trim();
  if (!trimmed) return null;

  // 1) Exact 2-letter ISO code (e.g. egress API `country_code`)
  if (/^[A-Za-z]{2}$/.test(trimmed)) {
    return trimmed.toUpperCase() === 'UK' ? 'GB' : trimmed.toUpperCase();
  }

  // Never show country flags on subscription traffic / expiry / notice rows
  // (e.g. "剩余流量：1022.87 GB" must not match "GB" as United Kingdom).
  if (INFO_NODE_RE.test(trimmed)) return null;

  // 2) Regional Indicator emoji flag sequence
  const emojiMatch = trimmed.match(FLAG_EMOJI_RE);
  if (emojiMatch) {
    const code = decodeFlagEmoji(emojiMatch[0]);
    if (code) return code;
  }

  // 3) Chinese / English region & city names
  for (const [code, re] of KEYWORD_RULES) {
    if (re.test(trimmed)) return code;
  }

  // 4) Standalone uppercase 2-letter prefix / token (e.g. `HK|BGP`, `US-01`, `SG 02`).
  // Ambiguous codes (`GB`, `IN`, `IT`, `ID`, `NO`, `AT`, `AR`) are intentionally
  // excluded here so units/IDs never trigger false flags; they still resolve via
  // exact ISO codes (step 1), emoji flags (step 2), and keywords (step 3).
  const tokenMatch = trimmed.match(/(?:^|[^A-Za-z])(HK|TW|JP|SG|US|KR|UK|DE|FR|CA|AU|NL|RU|CN|TR|MY|TH|VN|PH|BR|CH|SE|FI|ES|PL|UA|MO|AE|IE|DK|BE|MX|NZ)(?:$|[^A-Za-z])/);
  if (tokenMatch) {
    return normalizeCode(tokenMatch[1]);
  }

  return null;
}

/**
 * Strip leading Regional Indicator flag emoji sequences so Windows never draws
 * raw monochrome two-letter glyphs (`HK`, `TW`) next to our crisp SVG flag.
 * Display-only — never pass the stripped result to kernel IPC calls.
 */
export function stripFlagEmoji(text: string): string {
  return text.replace(LEADING_FLAG_EMOJI_RE, '').trimStart();
}
