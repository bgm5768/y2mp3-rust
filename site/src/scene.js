// 첫 화면의 3D 턴테이블. 곡을 고르면(3단계) 바늘이 내려가고 판이 돈다.
// 단계는 page.html의 show()가 'show' 이벤트로 알려 준다. 3D를 못 쓰면 원래의 그림이 그대로 남는다.
import * as THREE from 'three'
import { RoomEnvironment } from 'three/addons/environments/RoomEnvironment.js'
import { RoundedBoxGeometry } from 'three/addons/geometries/RoundedBoxGeometry.js'

const stage = document.getElementById('stage'), q = (s) => stage.querySelector(s)
const still = matchMedia('(prefers-reduced-motion: reduce)').matches
const canvas = document.createElement('canvas')
canvas.setAttribute('aria-hidden', 'true')
const renderer = new THREE.WebGLRenderer({ canvas, antialias: true, alpha: true })
renderer.toneMapping = THREE.NeutralToneMapping
renderer.shadowMap.enabled = true
renderer.shadowMap.type = THREE.PCFShadowMap

const scene = new THREE.Scene(), world = new THREE.Group(), camera = new THREE.PerspectiveCamera(26, 1, 1, 80)
scene.add(world)
scene.environment = new THREE.PMREMGenerator(renderer).fromScene(new RoomEnvironment(), 0.02).texture
scene.environmentIntensity = 0.6
const key = new THREE.DirectionalLight('#fff0dc', 3)
key.position.set(-4, 9, -3); key.castShadow = true
key.shadow.mapSize.set(1024, 1024); key.shadow.radius = 4; key.shadow.bias = -0.001; key.shadow.normalBias = 0.03
Object.assign(key.shadow.camera, { left: -6, right: 6, top: 6, bottom: -6, near: 1, far: 25 })
const fill = new THREE.DirectionalLight('#a78bff', 1.4)
fill.position.set(6, 4, 6)
scene.add(key, fill)

const mesh = (geo, mat, x = 0, y = 0, z = 0, to = world) => { const m = new THREE.Mesh(geo, mat); m.position.set(x, y, z); m.castShadow = m.receiveShadow = true; to.add(m); return m }
const metal = new THREE.MeshPhysicalMaterial({ color: '#dcd6ea', metalness: 1, roughness: 0.2 })
const dark = new THREE.MeshPhysicalMaterial({ color: '#17121f', roughness: 0.35, clearcoat: 0.6, clearcoatRoughness: 0.2 })
const lacquer = new THREE.MeshPhysicalMaterial({ color: '#c4affa', roughness: 0.34, clearcoat: 1, clearcoatRoughness: 0.06 })
const floor = mesh(new THREE.PlaneGeometry(60, 60), new THREE.ShadowMaterial({ opacity: 0.42, color: '#0d0230' }), 0, -0.62, 0)
floor.rotation.x = -Math.PI / 2; floor.castShadow = false

// 몸통, 발, 회전판
mesh(new RoundedBoxGeometry(6.1, 0.62, 4.75, 8, 0.2), lacquer, 0, -0.16, 0)
for (const [x, z] of [[-2.5, -1.8], [2.5, -1.8], [-2.5, 1.8], [2.5, 1.8]]) mesh(new THREE.CylinderGeometry(0.28, 0.24, 0.2, 32), dark, x, -0.53, z)
const CX = -0.75, spin = new THREE.Group()
spin.position.set(CX, 0, 0); world.add(spin)
mesh(new THREE.CylinderGeometry(2.17, 2.2, 0.14, 128), metal, 0, 0.22, 0, spin)

// 판: 홈을 따라 빛이 길게 번진다. u는 각도, v는 반지름
const R0 = 0.72, R1 = 2.08
const groove = document.createElement('canvas'); groove.width = 4; groove.height = 1024
{ const c = groove.getContext('2d'); let seed = 7; const rnd = () => (seed = seed * 16807 % 2147483647) / 2147483647
  for (let y = 0; y < 1024; y++) { const gap = [190, 430, 640, 850].some((g) => Math.abs(y - g) < 7); const n = gap ? 170 : 70 + rnd() * 120 + (y % 3) * 25; c.fillStyle = `rgb(${n} ${n} ${n})`; c.fillRect(0, y, 4, 1) } }
const bump = new THREE.CanvasTexture(groove); bump.wrapS = THREE.RepeatWrapping; bump.anisotropy = 16
const ring = new THREE.RingGeometry(R0, R1, 200, 1), uv = ring.attributes.uv
for (let i = 0; i < uv.count; i++) { const x = ring.attributes.position.getX(i), y = ring.attributes.position.getY(i); uv.setXY(i, (i % 201) / 200, (Math.hypot(x, y) - R0) / (R1 - R0)) }
ring.computeTangents()
const vinyl = new THREE.MeshPhysicalMaterial({ color: '#0b090e', roughness: 0.42, bumpMap: bump, bumpScale: 1.2, anisotropy: 0.95, anisotropyRotation: Math.PI / 2, specularIntensity: 1, envMapIntensity: 1.6, clearcoat: 0.25, clearcoatRoughness: 0.3 })
mesh(new THREE.CylinderGeometry(R1, R1, 0.06, 160), dark, 0, 0.325, 0, spin)
const top = mesh(ring, vinyl, 0, 0.358, 0, spin); top.rotation.x = -Math.PI / 2; top.castShadow = false

// 라벨
const FONT = getComputedStyle(document.body).fontFamily
const face = document.createElement('canvas'); face.width = face.height = 640
function paintLabel() {
  const c = face.getContext('2d'), [song, artist] = [q('.label span').textContent, q('.label i').textContent]
  c.fillStyle = '#ffc766'; c.fillRect(0, 0, 640, 640)
  c.fillStyle = '#ff9a86'; c.beginPath(); c.arc(320, 320, 320, 0, Math.PI); c.fill()
  c.strokeStyle = 'rgb(42 22 80 / .35)'; c.lineWidth = 3; c.beginPath(); c.arc(320, 320, 296, 0, 7); c.stroke()
  c.textAlign = 'center'; c.fillStyle = '#2a1650'
  c.font = `800 62px ${FONT}`
  const words = song.split(' '), lines = c.measureText(song).width > 440 && words.length > 1 ? [words.slice(0, Math.ceil(words.length / 2)).join(' '), words.slice(Math.ceil(words.length / 2)).join(' ')] : [song]
  lines.forEach((l, i) => c.fillText(l, 320, 205 - (lines.length - 1) * 34 + i * 68, 470))
  c.font = `500 46px ${FONT}`; c.fillText(artist, 320, 465, 400)
}
const labelMap = new THREE.CanvasTexture(face); labelMap.colorSpace = THREE.SRGBColorSpace; labelMap.anisotropy = 8
const label = mesh(new THREE.CircleGeometry(R0, 96), new THREE.MeshPhysicalMaterial({ map: labelMap, roughness: 0.6 }), 0, 0.361, 0, spin)
label.rotation.x = -Math.PI / 2; label.castShadow = false
mesh(new THREE.CylinderGeometry(0.045, 0.045, 0.2, 24), metal, 0, 0.43, 0, spin)

// 바늘대: 축에서 -z가 아니라 +z(앞) 쪽으로 뻗는다
const base = [2.25, -1.45]
mesh(new THREE.CylinderGeometry(0.5, 0.54, 0.14, 64), metal, base[0], 0.22, base[1])
mesh(new THREE.CylinderGeometry(0.24, 0.28, 0.42, 48), dark, base[0], 0.45, base[1])
const arm = new THREE.Group(); arm.position.set(base[0], 0.72, base[1]); world.add(arm)
const path = new THREE.CatmullRomCurve3([[0, 0, -0.55], [0, 0, 0.3], [0, 0.02, 1.6], [-0.06, 0, 2.3], [-0.26, -0.1, 2.72]].map((p) => new THREE.Vector3(...p)))
mesh(new THREE.TubeGeometry(path, 80, 0.05, 20), metal, 0, 0, 0, arm)
mesh(new THREE.SphereGeometry(0.15, 32, 24), metal, 0, 0, 0, arm)
const weight = mesh(new THREE.CylinderGeometry(0.2, 0.2, 0.36, 48), dark, 0, 0, -0.62, arm); weight.rotation.x = Math.PI / 2
const head = mesh(new RoundedBoxGeometry(0.2, 0.12, 0.46, 5, 0.04), dark, -0.35, -0.15, 2.9, arm); head.rotation.set(0.12, -0.45, 0)
mesh(new THREE.ConeGeometry(0.03, 0.14, 12), metal, -0.4, -0.25, 3.02, arm).rotation.x = Math.PI

// 단추와 다이얼
const lamp = new THREE.MeshStandardMaterial({ color: '#4a2a86', emissive: '#ffb84d', emissiveIntensity: 0 })
mesh(new THREE.CylinderGeometry(0.25, 0.27, 0.12, 48), metal, 2.45, 0.2, 1.75)
mesh(new THREE.CylinderGeometry(0.15, 0.15, 0.05, 40), lamp, 2.45, 0.275, 1.75)
const REST = 0.12, IN = -0.5 // 바늘대 각도: 쉬는 자리, 판의 바깥 홈

let at = 0, speed = 0, tall = false
const look = { x: 0, y: 0 }
arm.rotation.y = REST
function step(dt, time, snap) {
  const e = (k) => snap ? 1 : 1 - Math.exp(-k * dt), on = at === 3
  const over = Math.abs(arm.rotation.y - IN) < 0.09
  arm.rotation.y += ((on ? IN : REST) - arm.rotation.y) * e(3)
  arm.rotation.x += ((on && (over || snap) ? 0.045 : -0.05) - arm.rotation.x) * e(6)
  speed += ((on ? 3.49 : 0) - speed) * e(2) // 33과 1/3 회전
  spin.rotation.y -= speed * dt
  lamp.emissiveIntensity += ((on ? 2.4 : 0) - lamp.emissiveIntensity) * e(5)
  world.rotation.y += ((tall ? 0.18 : 0.34) + look.x * 0.13 - world.rotation.y) * e(3); world.rotation.x += (look.y * 0.06 - world.rotation.x) * e(3)
}
function size() {
  const { width: w, height: h } = stage.getBoundingClientRect()
  tall = w / h < 0.85
  renderer.setPixelRatio(Math.min(devicePixelRatio, 2)); renderer.setSize(w, h, false)
  camera.aspect = w / h
  const d = (tall ? 7.1 : 8.7) / 2 / Math.tan(THREE.MathUtils.degToRad(13)) / Math.min(camera.aspect, 1.25)
  camera.position.set(0, d * 0.72, d * 0.69); camera.lookAt(0, 0, 0)
  camera.setViewOffset(w, h, tall ? 0 : -w * 0.075, tall ? h * 0.27 : h * 0.1, w, h) // 앱 창이 놓일 자리를 비운다
  camera.updateProjectionMatrix()
}
let raf = 0, before = 0, visible = true, until = 0
function frame(t) {
  raf = 0
  const dt = Math.min((t - before) / 1000, 0.05); before = t
  const paused = stage.classList.contains('paused')
  step(dt, t / 1000)
  renderer.render(scene, camera)
  if (visible && !document.hidden && (!paused || t < until)) raf = requestAnimationFrame(frame)
}
function wake(ms = 1500) {
  until = performance.now() + ms
  if (still) { step(0, 0, true); renderer.render(scene, camera); return }
  if (!raf) { before = performance.now(); raf = requestAnimationFrame(frame) }
}
await Promise.all([500, 800].map((w) => document.fonts.load(`${w} 40px ${FONT}`, stage.textContent).catch(() => {})))
paintLabel()
at = +stage.dataset.at
q('.desk').before(canvas); stage.classList.add('gl')
size(); step(0, 0, true); renderer.render(scene, camera)
stage.addEventListener('show', (e) => { at = e.detail; wake() })
stage.addEventListener('wake', () => wake())
addEventListener('resize', () => { size(); wake() })
document.addEventListener('visibilitychange', () => wake())
new IntersectionObserver(([e]) => { visible = e.isIntersecting; if (visible) wake() }).observe(stage)
if (!still && matchMedia('(hover: hover)').matches) stage.addEventListener('pointermove', (e) => { const r = stage.getBoundingClientRect(); look.x = (e.clientX - r.left) / r.width * 2 - 1; look.y = (e.clientY - r.top) / r.height * 2 - 1; wake() })
canvas.addEventListener('webglcontextlost', () => { stage.classList.remove('gl'); canvas.remove() })
wake()
