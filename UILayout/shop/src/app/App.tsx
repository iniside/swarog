const modes = ['dark', 'light'] as const;

const colorRoles = [
  { role: 'ground', swatch: 'bg-ground' },
  { role: 'surface', swatch: 'bg-surface' },
  { role: 'raised', swatch: 'bg-raised' },
  { role: 'line', swatch: 'bg-line' },
  { role: 'text', swatch: 'bg-text' },
  { role: 'muted', swatch: 'bg-muted' },
  { role: 'accent', swatch: 'bg-accent' },
  { role: 'on-accent', swatch: 'bg-on-accent' },
];

const statusRoles = [
  { role: 'success', text: 'text-success' },
  { role: 'warning', text: 'text-warning' },
  { role: 'danger', text: 'text-danger' },
  { role: 'info', text: 'text-info' },
];

const typeStyles = [
  { token: 'type.display.2xl', style: 'type-display-2xl', sample: 'Kute ręcznie' },
  { token: 'type.display.xl', style: 'type-display-xl', sample: 'Nóż szefa 210 mm' },
  { token: 'type.display.lg', style: 'type-display-lg', sample: 'Forged this week' },
  { token: 'type.heading', style: 'type-heading', sample: 'Carbon-steel pan, 28 cm' },
  { token: 'type.title', style: 'type-title', sample: 'Handle in smoked oak, satin finish' },
  { token: 'type.body.lg', style: 'type-body-lg', sample: 'Every blade is heated, hammered and quenched by hand.' },
  { token: 'type.body', style: 'type-body', sample: 'Reserved for you for 35 minutes while you check out.' },
  { token: 'type.small', style: 'type-small', sample: 'Delivery by courier, parcel locker or pickup at the forge.' },
  { token: 'type.caption', style: 'type-caption', sample: 'In stock' },
  { token: 'type.mono', style: 'type-mono', sample: 'store.order_paid · 14:02:11.482' },
];

const spaces = [
  { token: 'space.1', width: 'w-1' },
  { token: 'space.2', width: 'w-2' },
  { token: 'space.3', width: 'w-3' },
  { token: 'space.4', width: 'w-4' },
  { token: 'space.6', width: 'w-6' },
  { token: 'space.8', width: 'w-8' },
  { token: 'space.12', width: 'w-12' },
  { token: 'space.16', width: 'w-16' },
  { token: 'space.24', width: 'w-24' },
  { token: 'space.32', width: 'w-32' },
];

const radii = [
  { token: 'radius.none', shape: 'rounded-none' },
  { token: 'radius.sm', shape: 'rounded-sm' },
  { token: 'radius.md', shape: 'rounded-md' },
  { token: 'radius.lg', shape: 'rounded-lg' },
  { token: 'radius.pill', shape: 'rounded-pill' },
];

const elevations = [
  { token: 'elevation.1', surface: 'bg-surface border-line shadow-1' },
  { token: 'elevation.2', surface: 'bg-raised border-line shadow-2' },
  { token: 'elevation.3', surface: 'bg-raised border-line shadow-3' },
  { token: 'elevation.glow', surface: 'bg-surface border-accent shadow-glow' },
];

const motions = [
  { token: 'strike', motion: 'motion-strike', use: 'Press, toggle, variant change.' },
  { token: 'drop', motion: 'motion-drop', use: 'Add to cart, drawers.' },
  { token: 'heat', motion: 'motion-heat', use: 'Glow rising on the live element.' },
  { token: 'cool', motion: 'motion-cool', use: 'Glow fading after an event.' },
];

export function App() {
  return (
    <main className="mx-auto flex max-w-screen-xl flex-col gap-16 p-4 md:p-12">
      <header className="flex flex-col gap-4 border-b border-line pb-8">
        <span className="type-mono text-muted">shop-design-system / foundations / forge</span>
        <h1 className="type-display-xl md:type-display-2xl">
          Fire and steel. <span className="text-accent">One accent.</span>
        </h1>
      </header>

      <section className="flex flex-col gap-6">
        <h2 className="type-display-lg">Colour roles</h2>
        <div className="grid gap-6 lg:grid-cols-2">
          {modes.map((mode) => (
            <div
              key={mode}
              data-skin="forge"
              data-mode={mode}
              className="flex flex-col gap-6 rounded-skin border-skin border-line bg-ground p-6 text-text"
            >
              <div className="flex items-center justify-between">
                <span className="type-heading">Forged to last</span>
                <span className="type-mono text-muted">forge · {mode}</span>
              </div>
              <div className="flex flex-wrap items-center gap-3">
                <button
                  type="button"
                  className="focus-ring rounded-skin bg-accent px-6 py-3 font-semibold text-on-accent transition-transform motion-strike active:scale-95"
                >
                  Add to cart
                </button>
                <button
                  type="button"
                  className="focus-ring rounded-skin border-skin border-line bg-surface px-6 py-3 font-semibold"
                >
                  Compare
                </button>
                <span className="type-small text-muted">3 left</span>
              </div>
              <ul className="grid grid-cols-2 gap-2 sm:grid-cols-4">
                {colorRoles.map(({ role, swatch }) => (
                  <li key={role} className="flex flex-col gap-1">
                    <div className={`h-12 rounded-skin border-skin border-line ${swatch}`} />
                    <span className="type-caption">{role}</span>
                  </li>
                ))}
              </ul>
              <ul className="flex flex-wrap gap-4">
                {statusRoles.map(({ role, text }) => (
                  <li key={role} className={`type-caption ${text}`}>
                    ● {role}
                  </li>
                ))}
              </ul>
            </div>
          ))}
        </div>
      </section>

      <section className="flex flex-col gap-6">
        <h2 className="type-display-lg">Type scale</h2>
        <ul className="flex flex-col gap-4">
          {typeStyles.map(({ token, style, sample }) => (
            <li key={token} className="flex flex-col gap-1">
              <span className="type-mono text-muted">{token}</span>
              <span className={style}>{sample}</span>
            </li>
          ))}
        </ul>
      </section>

      <section className="grid gap-12 lg:grid-cols-3">
        <div className="flex flex-col gap-4">
          <h2 className="type-heading">Spacing</h2>
          <ul className="flex flex-col gap-3">
            {spaces.map(({ token, width }) => (
              <li key={token} className="flex items-center gap-4">
                <span className="type-mono w-24 text-muted">{token}</span>
                <div className={`h-3 bg-accent ${width}`} />
              </li>
            ))}
          </ul>
        </div>
        <div className="flex flex-col gap-4">
          <h2 className="type-heading">Radius and borders</h2>
          <ul className="grid grid-cols-2 gap-4">
            {radii.map(({ token, shape }) => (
              <li key={token} className="flex flex-col gap-2">
                <div className={`h-16 border-hairline border-line bg-surface ${shape}`} />
                <span className="type-mono text-muted">{token}</span>
              </li>
            ))}
            <li className="flex flex-col gap-2">
              <div className="h-16 rounded-skin border-strong border-text bg-surface" />
              <span className="type-mono text-muted">border.strong</span>
            </li>
          </ul>
        </div>
        <div className="flex flex-col gap-4">
          <h2 className="type-heading">Elevation</h2>
          <ul className="grid grid-cols-2 gap-4">
            {elevations.map(({ token, surface }) => (
              <li key={token} className={`rounded-skin border-skin p-6 ${surface}`}>
                <span className="type-caption">{token}</span>
              </li>
            ))}
          </ul>
        </div>
      </section>

      <section className="flex flex-col gap-6">
        <h2 className="type-heading">Motion</h2>
        <ul className="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
          {motions.map(({ token, motion, use }) => (
            <li key={token}>
              <button
                type="button"
                className={`focus-ring flex w-full flex-col gap-2 rounded-skin border-skin border-line bg-surface p-6 text-left transition-shadow hover:shadow-glow ${motion}`}
              >
                <span className="type-title">{token}</span>
                <span className="type-small text-muted">{use}</span>
              </button>
            </li>
          ))}
        </ul>
      </section>
    </main>
  );
}
