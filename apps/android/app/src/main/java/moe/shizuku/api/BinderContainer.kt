package moe.shizuku.api

import android.os.IBinder
import android.os.Parcel
import android.os.Parcelable

/**
 * Binary-compatible Parcelable container matching `moe.shizuku.api.BinderContainer`
 * used by Shizuku Manager (v11–v13) and Sui to pass `IShizukuService` over `Bundle`.
 * Zero external Maven dependencies required.
 */
class BinderContainer : Parcelable {
    @JvmField
    val binder: IBinder?

    constructor(binder: IBinder?) {
        this.binder = binder
    }

    private constructor(parcel: Parcel) {
        this.binder = parcel.readStrongBinder()
    }

    override fun describeContents(): Int = 0

    override fun writeToParcel(dest: Parcel, flags: Int) {
        dest.writeStrongBinder(binder)
    }

    companion object {
        @JvmField
        val CREATOR: Parcelable.Creator<BinderContainer> = object : Parcelable.Creator<BinderContainer> {
            override fun createFromParcel(source: Parcel): BinderContainer = BinderContainer(source)
            override fun newArray(size: Int): Array<BinderContainer?> = arrayOfNulls(size)
        }
    }
}
