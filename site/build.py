# 소개 사이트를 네 언어로 만든다: python site/build.py
# pip install fonttools brotli 가 필요하다. 글꼴은 쓰는 글자만 남겨 작게 만든다.
import hashlib, html, json, pathlib, re, shutil, sys, urllib.request
from fontTools import subset, ttLib
from fontTools.varLib import instancer
HERE = pathlib.Path(__file__).parent
sys.path.insert(0, str(HERE / 'src'))
from words import SITE, WORDS

OUT, CACHE = HERE / 'public', HERE / '.fonts'
GOOGLE = 'https://raw.githubusercontent.com/google/fonts/main/ofl/'
FONTS = {'hahmlet.ttf': GOOGLE + 'hahmlet/Hahmlet%5Bwght%5D.ttf', 'shippori.ttf': GOOGLE + 'shipporimincho/ShipporiMincho-Medium.ttf',
         'serifsc.ttf': GOOGLE + 'notoserifsc/NotoSerifSC%5Bwght%5D.ttf',
         'pretendard.woff2': 'https://cdn.jsdelivr.net/npm/pretendard@1.3.9/dist/web/variable/woff2/PretendardVariable.woff2'}
HEAD = {'ko': ('hahmlet.ttf', 400), 'en': ('hahmlet.ttf', 400), 'ja': ('shippori.ttf', None), 'zh': ('serifsc.ttf', 500)}
NAMES = {'en': 'English', 'ko': '한국어', 'ja': '日本語', 'zh': '中文'}

def font(name, text, to, weight=None):
    src = CACHE / name
    if not src.exists():
        CACHE.mkdir(exist_ok=True)
        src.write_bytes(urllib.request.urlopen(FONTS[name]).read())
    f = ttLib.TTFont(src)
    missing = {c for c in text if ord(c) > 32 and ord(c) not in f.getBestCmap()}
    assert not missing or name == 'pretendard.woff2', (name, missing)  # 본문은 빠진 글자를 시스템 글꼴이 대신한다
    if weight: f = instancer.instantiateVariableFont(f, {'wght': weight})
    s = subset.Subsetter(subset.Options(layout_features=['*'])); s.populate(text=text); s.subset(f)
    f.flavor = 'woff2'; f.save(to)

def url(code): return SITE + ('/' if code == 'en' else f'/{code}/')

# 첫 주소(/)로 온 기기를 그 언어의 소개로 보낸다.
DOOR = """<script>try {
  const l = [localStorage.getItem('lang'), ...navigator.languages.map((l) => l.slice(0, 2))].find((l) => ['en', 'ko', 'ja', 'zh'].includes(l))
  if (l && l !== 'en') location.replace('/' + l + '/')
} catch {}</script>
"""

(OUT / 'a').mkdir(parents=True, exist_ok=True)
for n in ('icon.svg', 'scene.js'): shutil.copy(HERE / 'src' / n, OUT / 'a' / n)
shutil.copytree(HERE / 'src/shots', OUT / 'a', dirs_exist_ok=True)
page, css = ((HERE / 'src' / n).read_text('utf8') for n in ('page.html', 'style.css'))
version = hashlib.sha256(b''.join(p.read_bytes() for p in sorted((HERE / 'src').rglob('*.*')))).hexdigest()[:8]
for code, w in WORDS.items():
    assert w.keys() == WORDS['ko'].keys(), (code, w.keys() ^ WORDS['ko'].keys())
    assert all(len(w[k]) == len(WORDS['ko'][k]) for k in w if isinstance(w[k], list)), code
    # 글은 {{이름}}, 목록은 {{이름.0}}, 스크립트에 넣을 것은 {{js:이름}}
    shot = 'ko' if code == 'ko' else 'en'  # 앱 글꼴에 없는 한자가 있어 일본어·중국어도 영어로 찍은 화면을 쓴다
    v = {'code': code, 'shot': shot, 'shotSong': WORDS[shot]['songs'][0], 'shotArtist': WORDS[shot]['artists'][0], 'url': url(code), 'v': version, 'css': css, 'lang': NAMES[code],
         'bodyface': f'@font-face {{ font-family: Text; src: url(/a/text-{code}.woff2?{version}) format("woff2"); font-weight: 100 900; font-display: swap; }}' if code in ('ko', 'en') else '',
         'alternates': '\n'.join(f'<link rel="alternate" hreflang="{WORDS[c]["html"]}" href="{url(c)}">' for c in NAMES) + f'\n<link rel="alternate" hreflang="x-default" href="{url("en")}">',
         'langlinks': ''.join(f'<a href="/{c}/" lang="{WORDS[c]["html"]}" data-lang="{c}"{" aria-current=page" if c == code else ""}>{n}</a>' for c, n in NAMES.items())}
    for k, x in w.items():
        v['js:' + k] = json.dumps(x, ensure_ascii=False).replace('<', '\\u003c')
        for name, one in ([(k, x)] if isinstance(x, str) else [(f'{k}.{i}', y) for i, y in enumerate(x)]):
            v[name] = html.escape(one).replace('\n', '<br>')
    t = page.replace('{{css}}', css)
    t = re.sub(r'\{\{([\w.:]+)\}\}', lambda m: m[0] if m[1] == 'door' else v[m[1]], t)
    door, t = t.replace('{{door}}', DOOR), t.replace('{{door}}', '')
    heads = ''.join(re.findall(r'<h[12][^>]*>(.*?)</h[12]>', t, re.S))
    name, weight = HEAD[code]
    font(name, html.unescape(re.sub('<[^>]+>', '', heads)), OUT / f'a/head-{code}.woff2', weight)
    if code in ('ko', 'en'): font('pretendard.woff2', html.unescape(t) + ''.join(map(chr, range(32, 127))), OUT / f'a/text-{code}.woff2')
    (OUT / code).mkdir(exist_ok=True)
    (OUT / code / 'index.html').write_text(t, 'utf8', newline='\n')
    if code == 'en': (OUT / 'index.html').write_text(door, 'utf8', newline='\n')
print(OUT, version)
