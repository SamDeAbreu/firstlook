# Decaying 2-D turbulence (vorticity), pseudo-spectral, doubly periodic.
import numpy as np, netCDF4 as nc, time
N=384; L=2*np.pi
kx1=np.fft.rfftfreq(N,1.0/N); ky1=np.fft.fftfreq(N,1.0/N)
kx,ky=np.meshgrid(kx1,ky1); k2=kx**2+ky**2; k2z=k2.copy(); k2z[0,0]=1
rng=np.random.default_rng(11); kk=np.sqrt(k2)
spec=kk**4*np.exp(-(kk/14)**2)
wh=np.sqrt(spec)*np.exp(2j*np.pi*rng.random(k2.shape)); wh[0,0]=0
w0=np.fft.irfft2(wh,s=(N,N)); wh*=10/np.abs(w0).max()
dealias=(np.abs(kx)<N/3)&(np.abs(ky)<N/3)
kmax2=(N/3)**2
dt=0.005
nu=8.0/kmax2**4
E=np.exp(-nu*k2**4*dt/2)  # half-step integrating factor
def nl(wh):
    psih=wh/k2z; psih[0,0]=0
    u=np.fft.irfft2(1j*ky*psih,s=(N,N)); v=np.fft.irfft2(-1j*kx*psih,s=(N,N))
    wx=np.fft.irfft2(1j*kx*wh,s=(N,N)); wy=np.fft.irfft2(1j*ky*wh,s=(N,N))
    return -np.fft.rfft2(u*wx+v*wy)*dealias
frames=[]; t0=time.time()
for n in range(2600):
    # RK4 with integrating factor
    a=nl(wh)
    b=nl(E*(wh+0.5*dt*a))
    c=nl(E*wh+0.5*dt*b)
    d=nl(E*E*wh+dt*E*c)
    wh=E*E*wh+dt/6*(E*E*a+2*E*(b+c)+d)
    if n>=300 and n%20==0:
        frames.append(np.fft.irfft2(wh,s=(N,N)).astype('f4'))
        if len(frames)%20==0: print(len(frames), np.abs(frames[-1]).max(), round(time.time()-t0), flush=True)
import sys
d=nc.Dataset(sys.argv[1] if len(sys.argv)>1 else 'turbulence.nc','w')
d.title='Decaying two-dimensional turbulence (pseudo-spectral simulation, 384 x 384)'
d.createDimension('time',len(frames)); d.createDimension('y',N); d.createDimension('x',N)
t=d.createVariable('time','f8',('time',)); t.units='seconds since 2000-01-01'; t.standard_name='time'; t[:]=np.arange(len(frames))*20*dt*1000
x=d.createVariable('x','f4',('x',)); x[:]=np.arange(N)*L/N; x.long_name='x'
y=d.createVariable('y','f4',('y',)); y[:]=np.arange(N)*L/N; y.long_name='y'
v=d.createVariable('vorticity','f4',('time','y','x'),zlib=True,complevel=4); v.units='s-1'; v.long_name='relative vorticity'
v[:]=np.stack(frames); d.close(); print('done')
