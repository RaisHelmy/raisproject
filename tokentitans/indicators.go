package main

// Port of raistrade/src/shared/indicators.ts. Every series is aligned with its input and NaN
// until enough data, exactly like the TS version (NaN comparisons are false in both languages).

import "math"

var NaN = math.NaN()

func isNaN(v float64) bool { return v != v }

// truthy mirrors JS truthiness for numbers (0 and NaN are falsy).
func truthy(v float64) bool { return v != 0 && !isNaN(v) }

func nanSeries(n int) []float64 {
	o := make([]float64, n)
	for i := range o {
		o[i] = NaN
	}
	return o
}

func at(v []float64, i int) float64 {
	if i < 0 || i >= len(v) {
		return NaN
	}
	return v[i]
}

func SMA(v []float64, p int) []float64 {
	out := nanSeries(len(v))
	s := 0.0
	for i := range v {
		s += v[i]
		if i >= p {
			s -= v[i-p]
		}
		if i >= p-1 {
			out[i] = s / float64(p)
		}
	}
	return out
}

func EMA(v []float64, p int) []float64 {
	out := nanSeries(len(v))
	k := 2 / float64(p+1)
	prev := NaN
	for i := range v {
		if i == p-1 {
			s := 0.0
			for _, x := range v[:p] {
				s += x
			}
			prev = s / float64(p)
		} else if i >= p {
			prev = v[i]*k + prev*(1-k)
		}
		out[i] = prev
	}
	return out
}

func STDEV(v []float64, p int) []float64 {
	m := SMA(v, p)
	out := nanSeries(len(v))
	for i := range v {
		if i < p-1 {
			continue
		}
		s := 0.0
		for j := i - p + 1; j <= i; j++ {
			d := v[j] - m[i]
			s += d * d
		}
		out[i] = math.Sqrt(s / float64(p))
	}
	return out
}

func RSI(v []float64, p int) []float64 {
	out := nanSeries(len(v))
	g, l := 0.0, 0.0
	fp := float64(p)
	for i := 1; i < len(v); i++ {
		d := v[i] - v[i-1]
		up, dn := math.Max(d, 0), math.Max(-d, 0)
		if i <= p {
			g += up / fp
			l += dn / fp
		} else {
			g = (g*(fp-1) + up) / fp
			l = (l*(fp-1) + dn) / fp
		}
		if i >= p {
			if l == 0 {
				out[i] = 100
			} else {
				out[i] = 100 - 100/(1+g/l)
			}
		}
	}
	return out
}

func MACD(v []float64, fast, slow, signal int) (line, sig, hist []float64) {
	f, s := EMA(v, fast), EMA(v, slow)
	line = make([]float64, len(v))
	for i := range v {
		line[i] = f[i] - s[i]
	}
	sig = emaNaN(line, signal)
	hist = make([]float64, len(v))
	for i := range v {
		hist[i] = line[i] - sig[i]
	}
	return
}

func BOLL(v []float64, p int, mult float64) (mid, upper, lower []float64) {
	mid, sd := SMA(v, p), STDEV(v, p)
	upper, lower = make([]float64, len(v)), make([]float64, len(v))
	for i := range v {
		upper[i] = mid[i] + mult*sd[i]
		lower[i] = mid[i] - mult*sd[i]
	}
	return
}

func HIGHEST(v []float64, p int) []float64 {
	out := nanSeries(len(v))
	for i := range v {
		if i < p-1 {
			continue
		}
		m := math.Inf(-1)
		for j := max(0, i-p+1); j <= i; j++ {
			if isNaN(v[j]) {
				m = NaN
				break
			}
			m = math.Max(m, v[j])
		}
		out[i] = m
	}
	return out
}

func LOWEST(v []float64, p int) []float64 {
	out := nanSeries(len(v))
	for i := range v {
		if i < p-1 {
			continue
		}
		m := math.Inf(1)
		for j := max(0, i-p+1); j <= i; j++ {
			if isNaN(v[j]) {
				m = NaN
				break
			}
			m = math.Min(m, v[j])
		}
		out[i] = m
	}
	return out
}

func STOCH(h, l, c []float64, kp, dp int) (k, d []float64) {
	hh, ll := HIGHEST(h, kp), LOWEST(l, kp)
	k = make([]float64, len(c))
	z := make([]float64, len(c))
	for i, x := range c {
		if hh[i] == ll[i] {
			k[i] = 50
		} else {
			k[i] = (x - ll[i]) / (hh[i] - ll[i]) * 100
		}
		if isNaN(k[i]) {
			z[i] = 0
		} else {
			z[i] = k[i]
		}
	}
	d = SMA(z, dp)
	for i := range d {
		if i < kp+dp-2 {
			d[i] = NaN
		}
	}
	return
}

func ATR(h, l, c []float64, p int) []float64 {
	n := len(c)
	tr := make([]float64, n)
	for i := range c {
		if i == 0 {
			tr[i] = h[0] - l[0]
		} else {
			tr[i] = math.Max(h[i]-l[i], math.Max(math.Abs(h[i]-c[i-1]), math.Abs(l[i]-c[i-1])))
		}
	}
	out := nanSeries(n)
	prev := NaN
	fp := float64(p)
	for i := 0; i < n; i++ {
		if i == p-1 {
			s := 0.0
			for _, x := range tr[:p] {
				s += x
			}
			prev = s / fp
		} else if i >= p {
			prev = (prev*(fp-1) + tr[i]) / fp
		}
		out[i] = prev
	}
	return out
}

func SUPERTREND(h, l, c []float64, p int, mult float64) []float64 {
	a := ATR(h, l, c, p)
	dir := nanSeries(len(c))
	upper, lower, d := NaN, NaN, 1.0
	for i := range c {
		if isNaN(a[i]) {
			continue
		}
		mid := (h[i] + l[i]) / 2
		bu, bl := mid+mult*a[i], mid-mult*a[i]
		cp := at(c, i-1)
		if isNaN(upper) || bu < upper || cp > upper {
			upper = bu
		}
		if isNaN(lower) || bl > lower || cp < lower {
			lower = bl
		}
		if d == 1 && c[i] < lower {
			d = -1
		} else if d == -1 && c[i] > upper {
			d = 1
		}
		dir[i] = d
	}
	return dir
}

func crossUp(a, b []float64, i int) bool   { return at(a, i-1) <= at(b, i-1) && at(a, i) > at(b, i) }
func crossDown(a, b []float64, i int) bool { return at(a, i-1) >= at(b, i-1) && at(a, i) < at(b, i) }
func crossUpN(a []float64, b float64, i int) bool {
	return at(a, i-1) <= b && at(a, i) > b
}
func crossDownN(a []float64, b float64, i int) bool {
	return at(a, i-1) >= b && at(a, i) < b
}

func WMA(v []float64, p int) []float64 {
	den := float64(p*(p+1)) / 2
	out := nanSeries(len(v))
	for i := range v {
		if i < p-1 {
			continue
		}
		s := 0.0
		for j := 0; j < p; j++ {
			s += v[i-j] * float64(p-j)
		}
		out[i] = s / den
	}
	return out
}

func firstValid(v []float64) int {
	for i, x := range v {
		if !isNaN(x) {
			return i
		}
	}
	return -1
}

func emaNaN(v []float64, p int) []float64 {
	out := nanSeries(len(v))
	if f := firstValid(v); f >= 0 {
		copy(out[f:], EMA(v[f:], p))
	}
	return out
}

func DEMA(v []float64, p int) []float64 {
	e := EMA(v, p)
	ee := emaNaN(e, p)
	out := make([]float64, len(v))
	for i := range e {
		out[i] = 2*e[i] - ee[i]
	}
	return out
}

func TEMA(v []float64, p int) []float64 {
	e := EMA(v, p)
	ee := emaNaN(e, p)
	eee := emaNaN(ee, p)
	out := make([]float64, len(v))
	for i := range e {
		out[i] = 3*e[i] - 3*ee[i] + eee[i]
	}
	return out
}

func HMA(v []float64, p int) []float64 {
	half, full := WMA(v, max(1, p/2)), WMA(v, p)
	raw := make([]float64, len(v))
	for i := range raw {
		raw[i] = 2*half[i] - full[i]
	}
	out := nanSeries(len(v))
	if f := firstValid(raw); f >= 0 {
		copy(out[f:], WMA(raw[f:], max(1, int(math.Round(math.Sqrt(float64(p)))))))
	}
	return out
}

func RMA(v []float64, p int) []float64 {
	out := nanSeries(len(v))
	prev, n, s := NaN, 0, 0.0
	fp := float64(p)
	for i := range v {
		if isNaN(v[i]) {
			continue
		}
		if n < p {
			s += v[i]
			n++
			if n == p {
				prev = s / fp
			}
		} else {
			prev = (prev*(fp-1) + v[i]) / fp
		}
		out[i] = prev
	}
	return out
}

func DMI(h, l, c []float64, p int) (plus, minus, adx []float64) {
	n := len(c)
	pdm, mdm, tr := nanSeries(n), nanSeries(n), nanSeries(n)
	for i := 1; i < n; i++ {
		up, dn := h[i]-h[i-1], l[i-1]-l[i]
		pdm[i], mdm[i] = 0, 0
		if up > dn && up > 0 {
			pdm[i] = up
		}
		if dn > up && dn > 0 {
			mdm[i] = dn
		}
		tr[i] = math.Max(h[i]-l[i], math.Max(math.Abs(h[i]-c[i-1]), math.Abs(l[i]-c[i-1])))
	}
	str, sp, sm := RMA(tr, p), RMA(pdm, p), RMA(mdm, p)
	plus, minus = make([]float64, n), make([]float64, n)
	dx := make([]float64, n)
	for i := 0; i < n; i++ {
		plus[i], minus[i] = NaN, NaN
		if truthy(str[i]) {
			plus[i] = 100 * sp[i] / str[i]
			minus[i] = 100 * sm[i] / str[i]
		}
		dx[i] = NaN
		if s := plus[i] + minus[i]; truthy(s) {
			dx[i] = 100 * math.Abs(plus[i]-minus[i]) / s
		}
	}
	adx = RMA(dx, p)
	return
}

func PSAR(h, l []float64, step, mx float64) []float64 {
	dir := nanSeries(len(h))
	if len(h) < 2 {
		return dir
	}
	up, sar, ep, af := true, l[0], h[0], step
	for i := 1; i < len(h); i++ {
		sar = sar + af*(ep-sar)
		if up {
			sar = math.Min(sar, math.Min(l[i-1], l[max(0, i-2)]))
			if l[i] < sar {
				up, sar, ep, af = false, ep, l[i], step
			} else if h[i] > ep {
				ep, af = h[i], math.Min(mx, af+step)
			}
		} else {
			sar = math.Max(sar, math.Max(h[i-1], h[max(0, i-2)]))
			if h[i] > sar {
				up, sar, ep, af = true, ep, h[i], step
			} else if l[i] < ep {
				ep, af = l[i], math.Min(mx, af+step)
			}
		}
		if up {
			dir[i] = 1
		} else {
			dir[i] = -1
		}
	}
	return dir
}

func LINREG_SLOPE(v []float64, p int) []float64 {
	fp := float64(p)
	sx := fp * (fp - 1) / 2
	sxx := (fp - 1) * fp * (2*fp - 1) / 6
	den := fp*sxx - sx*sx
	out := nanSeries(len(v))
	for i := range v {
		if i < p-1 {
			continue
		}
		sy, sxy := 0.0, 0.0
		for j := 0; j < p; j++ {
			y := v[i-p+1+j]
			sy += y
			sxy += float64(j) * y
		}
		out[i] = (fp*sxy - sx*sy) / den
	}
	return out
}
