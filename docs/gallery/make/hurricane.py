# An idealized hurricane: radar reflectivity (dBZ) in 3-D, 24 hourly steps.
import numpy as np, netCDF4 as nc
nx=ny=260; nz=36; nt=24
lon0,lat0=-74.0,25.0
lon=lon0+np.linspace(-4.5,4.5,nx); lat=lat0+np.linspace(-4.5,4.5,ny); z=np.linspace(0.25,17,nz)
X,Y=np.meshgrid((lon-lon0)*111*np.cos(np.radians(lat0)),(lat-lat0)*111)
R=np.hypot(X,Y); TH=np.arctan2(Y,X)
rng=np.random.default_rng(5)
def noise2(scale,slope=1.0):
    f=np.fft.fft2(rng.standard_normal((ny,nx)))
    kx,ky=np.meshgrid(np.fft.fftfreq(nx),np.fft.fftfreq(ny)); k=np.hypot(kx,ky)+1e-6
    w=np.exp(-(k*scale)**2)*k**-slope; w[0,0]=0
    g=np.real(np.fft.ifft2(f*w)); g=g/g.std()
    return np.clip(g,-2.5,2.5)/2.5
cells=noise2(2.0,0.6)      # convective cells
patches=noise2(8.0,1.0)    # larger structure
anv=noise2(12.0,1.2)
out=np.full((nt,nz,ny,nx),np.nan,'f4')
for t in range(nt):
    rot=-t*2*np.pi/48
    # Rotate the texture with the storm (nearest neighbour on the polar angle).
    sh=lambda a: np.roll(a,int(t*1.5),axis=1)
    c,p=sh(cells),sh(patches)
    for k,h in enumerate(z):
        rm=32+1.8*h
        eyewall=50*np.exp(-((R-rm)/(7+0.3*h))**2)*(1+0.18*np.cos(TH+rot*1.3)+0.08*c)
        bands=0.0
        for arm,(amp,r0,w) in enumerate([(40,120,70),(34,190,90),(26,260,80)]):
            ph=2*(TH-rot)-2.1*np.log(np.maximum(R,5)/45)+arm*2.1
            bands=bands+amp*np.clip(np.cos(ph),0,None)**4*np.exp(-((R-r0)/w)**2)
        bands*= (R>55)*(0.75+0.35*c)
        stra=20*np.exp(-((R-120)/140)**2)*(1+0.25*p)
        vert=np.exp(-((h-3.5)/6.0)**2)
        bright=7*np.exp(-((h-4.8)/0.45)**2)*(R>65)
        top=15.8-5.5*(np.clip(R,0,400)/300)**1.3+0.9*p
        anvil=22*np.exp(-((h-(top-2.5))/1.8)**2)*np.exp(-((R-100)/160)**2)*(1+0.3*anv)
        eye=1-np.exp(-(R/(rm-10))**6)
        dbz=(eyewall*np.exp(-((h-4)/9)**2)+(bands+stra)*vert+bright+anvil)*eye-3
        dbz=np.where((h<=top)&(dbz>=6),dbz,np.nan)
        out[t,k]=dbz
import sys
d=nc.Dataset(sys.argv[1] if len(sys.argv)>1 else 'hurricane.nc','w')
d.title='An idealized hurricane: radar reflectivity (synthetic, for illustration)'
for n,v in [('time',nt),('height',nz),('lat',ny),('lon',nx)]: d.createDimension(n,v)
tv=d.createVariable('time','f8',('time',)); tv.units='hours since 2024-09-10 00:00'; tv.standard_name='time'; tv[:]=np.arange(nt)
hv=d.createVariable('height','f4',('height',)); hv.units='km'; hv.positive='up'; hv.standard_name='height'; hv[:]=z
la=d.createVariable('lat','f4',('lat',)); la.units='degrees_north'; la[:]=lat
lo=d.createVariable('lon','f4',('lon',)); lo.units='degrees_east'; lo[:]=lon
v=d.createVariable('reflectivity','f4',('time','height','lat','lon'),zlib=True,complevel=4,fill_value=np.float32(np.nan))
v.units='dBZ'; v.long_name='radar reflectivity'
v[:]=out; d.close(); print('ok', np.nanmax(out))
