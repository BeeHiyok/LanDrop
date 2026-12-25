package com.landrop.android

import android.Manifest
import android.annotation.SuppressLint
import android.content.ContentResolver
import android.content.Context
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.ImageFormat
import android.graphics.Matrix
import android.graphics.SurfaceTexture
import android.hardware.camera2.*
import android.media.ImageReader
import android.net.Uri
import android.os.Handler
import android.os.HandlerThread
import android.view.Surface
import android.view.TextureView
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.findViewTreeLifecycleOwner
import com.google.zxing.*
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader
import java.util.concurrent.atomic.AtomicBoolean

// On-device only. Camera frames, QR fragments and gallery URIs are never logged.
private fun decode(source: LuminanceSource): String? {
    for (frame in listOf(source,source.invert())) {
        try {
            return QRCodeReader().decode(BinaryBitmap(HybridBinarizer(frame)),
                mapOf(DecodeHintType.TRY_HARDER to true)).text
        } catch (_:ReaderException) { /* try inverse or the next frame */ }
    }
    return null
}

internal fun decodeImage(resolver:ContentResolver, uri:Uri):String? {
    require(uri.scheme==ContentResolver.SCHEME_CONTENT)
    val options=BitmapFactory.Options().apply { inJustDecodeBounds=true }
    resolver.openInputStream(uri)?.use { BitmapFactory.decodeStream(it,null,options) }
    require(options.outWidth in 1..50000 && options.outHeight in 1..50000)
    options.inJustDecodeBounds=false
    options.inSampleSize=1
    while(maxOf(options.outWidth,options.outHeight)/options.inSampleSize>2600 ||
        (options.outWidth.toLong()*options.outHeight) / options.inSampleSize / options.inSampleSize>4_000_000L) {
        options.inSampleSize *= 2
    }
    val bitmap=resolver.openInputStream(uri)?.use{BitmapFactory.decodeStream(it,null,options)} ?: return null
    val w=bitmap.width;val h=bitmap.height
    val pixels=IntArray(w*h)
    bitmap.getPixels(pixels,0,w,0,0,w,h)
    bitmap.recycle()
    return decode(RGBLuminanceSource(w,h,pixels))
}

internal fun encodeImage(content:String):Bitmap{
    val qr=com.google.zxing.qrcode.QRCodeWriter().encode(content,BarcodeFormat.QR_CODE,660,660,
        mapOf(EncodeHintType.MARGIN to 4,EncodeHintType.ERROR_CORRECTION to com.google.zxing.qrcode.decoder.ErrorCorrectionLevel.M))
    val px=IntArray(qr.width*qr.height){i->if(qr[i%qr.width,i/qr.width])0xff102544.toInt() else 0xffffffff.toInt()}
    return Bitmap.createBitmap(px,qr.width,qr.height,Bitmap.Config.ARGB_8888)
}

/** Rear-camera preview and bounded Y-plane analysis. The session follows
 * window and Activity lifetime. Disposing it cannot trigger a second dial. */
internal class CameraPreview(context:Context,private val result:(String?)->Unit) :
    TextureView(context), TextureView.SurfaceTextureListener {
    private var lifecycle:Lifecycle?=null
    private val observer=LifecycleEventObserver { _,event->
        when(event) {
            Lifecycle.Event.ON_PAUSE,Lifecycle.Event.ON_STOP,Lifecycle.Event.ON_DESTROY->stop()
            Lifecycle.Event.ON_RESUME->start()
            else->Unit
        }
    }
    private var running:Run?=null

    init { surfaceTextureListener=this }
    override fun onAttachedToWindow(){
        super.onAttachedToWindow()
        lifecycle=findViewTreeLifecycleOwner()?.lifecycle
        lifecycle?.addObserver(observer)
        start()
    }
    override fun onDetachedFromWindow(){
        lifecycle?.removeObserver(observer)
        lifecycle=null
        stop()
        super.onDetachedFromWindow()
    }
    override fun onSurfaceTextureAvailable(surface:SurfaceTexture,width:Int,height:Int)=start()
    override fun onSurfaceTextureSizeChanged(surface:SurfaceTexture,width:Int,height:Int){stop();start()}
    override fun onSurfaceTextureUpdated(surface:SurfaceTexture){}
    override fun onSurfaceTextureDestroyed(surface:SurfaceTexture):Boolean{stop();return true}
    private fun start(){
        if(running!=null || !isAttachedToWindow || !isAvailable || lifecycle?.currentState?.isAtLeast(Lifecycle.State.RESUMED)==false)return
        val texture=surfaceTexture?:return
        val job=Run()
        running=job
        try{ job.open(texture) }catch(_:Exception){job.finish(null)}
    }
    private fun stop(){ running?.close();running=null }

    private inner class Run {
        private val worker=HandlerThread("LD-Camera").also{it.start()}
        private val handler=Handler(worker.looper)
        private val done=AtomicBoolean(false)
        private var device:CameraDevice?=null
        private var reader:ImageReader?=null
        private var session:CameraCaptureSession?=null
        private var preview:Surface?=null
        private var last=0L
        fun finish(text:String?){
            if(done.compareAndSet(false,true)) post {
                if(running===this) {stop();result(text)}
            }
        }
        fun close(){
            done.set(true)
            handler.post{
                session?.close()
                device?.close()
                reader?.close()
                preview?.release()
                worker.quitSafely()
            }
        }
        @SuppressLint("MissingPermission")
        fun open(texture:SurfaceTexture){
            if(context.checkSelfPermission(Manifest.permission.CAMERA)!=PackageManager.PERMISSION_GRANTED){finish(null);return}
            val manager=checkNotNull(context.getSystemService(CameraManager::class.java))
            val id=manager.cameraIdList.firstOrNull{manager.getCameraCharacteristics(it)[CameraCharacteristics.LENS_FACING]==CameraCharacteristics.LENS_FACING_BACK}
                ?:manager.cameraIdList.first()
            val spec=manager.getCameraCharacteristics(id)
            val config=checkNotNull(spec[CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP])
            val previews=config.getOutputSizes(SurfaceTexture::class.java).toSet()
            val sizes=config.getOutputSizes(ImageFormat.YUV_420_888).filter { it in previews }
            val size=sizes.filter{it.width<=1280 && it.height<=960}.maxByOrNull{it.width*it.height}
                ?:sizes.minBy{it.width*it.height}
            val focus=spec[CameraCharacteristics.CONTROL_AF_AVAILABLE_MODES]?.contains(CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE)==true
            texture.setDefaultBufferSize(size.width,size.height)
            val rotation=(spec[CameraCharacteristics.SENSOR_ORIENTATION]?:90) - (display?.rotation?:0)*90
            val aspect=if(rotation%180==0)size.width.toFloat()/size.height else size.height.toFloat()/size.width
            val factor=aspect*height/width.coerceAtLeast(1)
            val matrix=Matrix()
            matrix.setScale(maxOf(1f,factor),maxOf(1f,1f/factor),width/2f,height/2f)
            if(display?.rotation==Surface.ROTATION_90 || display?.rotation==Surface.ROTATION_270){
                matrix.postRotate(if(display?.rotation==Surface.ROTATION_90)-90f else 90f,width/2f,height/2f)
            }
            setTransform(matrix)
            val screen=Surface(texture)
            preview=screen
            val images=ImageReader.newInstance(size.width,size.height,ImageFormat.YUV_420_888,3)
            reader=images
            images.setOnImageAvailableListener({queue->
                if (!done.get()) runCatching{
                    queue.acquireLatestImage()?.use { image->
                        val now=android.os.SystemClock.elapsedRealtime()
                        if(now-last<180L)return@use
                        last=now
                        val plane=image.planes[0];val row=plane.rowStride
                        val bytes=ByteArray(image.width*image.height)
                        for(y in 0 until image.height){
                            plane.buffer.position(y*row)
                            plane.buffer.get(bytes,y*image.width,image.width)
                        }
                        val src=PlanarYUVLuminanceSource(bytes,image.width,image.height,0,0,image.width,image.height,false)
                        decode(src)?.let(::finish)
                    }
                }
            },handler)
            manager.openCamera(id,object:CameraDevice.StateCallback(){
                @Suppress("DEPRECATION")
                override fun onOpened(camera:CameraDevice){
                    if(done.get()){camera.close();return}
                    device=camera
                    try{
                        val targets=listOf(screen,images.surface)
                        camera.createCaptureSession(targets,object:CameraCaptureSession.StateCallback(){
                            override fun onConfigured(s:CameraCaptureSession){
                                if(done.get()){s.close();return}
                                session=s
                                try{
                                    val request=camera.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW)
                                    targets.forEach{request.addTarget(it)}
                                    if(focus)request.set(CaptureRequest.CONTROL_AF_MODE,CaptureRequest.CONTROL_AF_MODE_CONTINUOUS_PICTURE)
                                    s.setRepeatingRequest(request.build(),null,handler)
                                }catch(_:Exception){finish(null)}
                            }
                            override fun onConfigureFailed(s:CameraCaptureSession){s.close();finish(null)}
                        },handler)
                    }catch(_:Exception){finish(null)}
                }
                override fun onDisconnected(camera:CameraDevice){camera.close();finish(null)}
                override fun onError(camera:CameraDevice,error:Int){camera.close();finish(null)}
            },handler)
        }
    }
}
